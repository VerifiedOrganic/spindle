use super::*;
use sha2::{Digest, Sha256};
use spindle_core::models::{
    ContentRating, ListVoiceAnchorsInput, ListVoiceAnchorsOutput, SaveVoiceAnchorInput,
    SaveVoiceAnchorOutput, VoiceAnchor, VoiceAnchorKind,
};
use std::collections::HashSet;

const MAX_EXCERPT_CHARS: usize = 2_000;
const MAX_NOTE_CHARS: usize = 500;
const MAX_POSITIVE_ANCHORS_PER_SCENE: usize = 6;
const MAX_ANTI_EXAMPLES_PER_SCENE: usize = 4;

fn content_rating_rank(rating: &ContentRating) -> u8 {
    match rating {
        ContentRating::General => 0,
        ContentRating::Teen => 1,
        ContentRating::Mature => 2,
        ContentRating::Explicit => 3,
    }
}

fn anchor_sha256_hex(excerpt: &str) -> String {
    format!("{:x}", Sha256::digest(excerpt.as_bytes()))
}

fn normalize_trimmed_bounded(value: &str, field: &str, max_chars: usize) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        anyhow::bail!("{field} must not be empty");
    }
    if trimmed.chars().count() > max_chars {
        anyhow::bail!("{field} exceeds maximum length of {max_chars} characters");
    }
    Ok(trimmed.to_string())
}

fn normalize_optional_note(value: Option<&str>) -> anyhow::Result<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_NOTE_CHARS {
        anyhow::bail!("note exceeds maximum length of {MAX_NOTE_CHARS} characters");
    }
    Ok(Some(trimmed.to_string()))
}

/// Rank an anchor's relevance to the current scene (lower comes first).
fn scene_anchor_priority_bucket(
    anchor: &VoiceAnchor,
    present_set: &HashSet<&str>,
    target_rating: Option<&ContentRating>,
    has_system_overlay: bool,
) -> u8 {
    let matches_present_char = anchor
        .character_id
        .as_deref()
        .is_some_and(|cid| present_set.contains(cid));
    let mature_or_explicit = matches!(
        target_rating,
        Some(ContentRating::Mature | ContentRating::Explicit)
    );
    match anchor.kind {
        VoiceAnchorKind::CharacterDialogue if matches_present_char => 0,
        VoiceAnchorKind::NarratorVoice => 1,
        VoiceAnchorKind::SystemVoice if has_system_overlay => 2,
        VoiceAnchorKind::IntimacyChemistry if mature_or_explicit && matches_present_char => 2,
        VoiceAnchorKind::IntimacyChemistry if mature_or_explicit => 3,
        VoiceAnchorKind::ActionRhythm => 4,
        VoiceAnchorKind::CharacterDialogue => 5,
        VoiceAnchorKind::SystemVoice => 6,
        VoiceAnchorKind::IntimacyChemistry => 7,
        VoiceAnchorKind::AntiExample => 8,
    }
}

impl SqliteSpindleService {
    async fn resolve_voice_anchor_branch(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
    ) -> Result<String> {
        let _ = self.repository.get_project(project_id).await?;
        let branch = match branch_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => {
                let branch = self.repository.get_branch(id).await?;
                if branch.project_id.as_deref() != Some(project_id) {
                    anyhow::bail!("branch {id} does not belong to project {project_id}");
                }
                branch
            }
            None => self.repository.get_active_branch(project_id).await?,
        };
        Ok(branch.id)
    }

    async fn validate_voice_anchor_links(
        &self,
        project_id: &str,
        branch_id: &str,
        character_id: Option<&str>,
        scene_id: Option<&str>,
    ) -> Result<(Option<String>, Option<String>)> {
        let resolved_character_id = match character_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(cid) => {
                let chars = self
                    .repository
                    .list_characters_by_project_and_branch(project_id, branch_id)
                    .await?;
                if !chars.iter().any(|c| c.id == cid) {
                    anyhow::bail!(
                        "character {cid} does not exist on branch {branch_id} of project {project_id}"
                    );
                }
                Some(cid.to_string())
            }
            None => None,
        };
        let resolved_scene_id = match scene_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(sid) => {
                let scene = self.repository.get_scene(sid).await?;
                if scene.project_id != project_id {
                    anyhow::bail!("scene {sid} does not belong to project {project_id}");
                }
                Some(sid.to_string())
            }
            None => None,
        };
        Ok((resolved_character_id, resolved_scene_id))
    }

    /// Create or update a branch-scoped curated voice anchor.
    pub async fn save_voice_anchor(
        &self,
        input: SaveVoiceAnchorInput,
    ) -> Result<SaveVoiceAnchorOutput> {
        // Pick the effective revision and write it under one reservation.
        // A concurrent retry must patch that revision, not clone it again.
        let pool = self.repository.pool();
        if pool.in_application_transaction() {
            return self.save_voice_anchor_in_tx(input).await;
        }
        pool.application_transaction(true, || self.save_voice_anchor_in_tx(input))
            .await
    }

    async fn save_voice_anchor_in_tx(
        &self,
        input: SaveVoiceAnchorInput,
    ) -> Result<SaveVoiceAnchorOutput> {
        let branch_id = self
            .resolve_voice_anchor_branch(&input.project_id, input.branch_id.as_deref())
            .await?;
        let now = chrono::Utc::now();
        let requested = input
            .anchor_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let anchor_id = match (requested, input.kind, input.excerpt.as_deref()) {
            (Some(id), _, _) => Some(id.to_owned()),
            (None, Some(kind), Some(raw)) => {
                let excerpt = normalize_trimmed_bounded(raw, "excerpt", MAX_EXCERPT_CHARS)?;
                let character = input
                    .character_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty());
                self.repository
                    .local_voice_anchor_id(
                        &input.project_id,
                        &branch_id,
                        kind,
                        character,
                        &anchor_sha256_hex(&excerpt),
                    )
                    .await?
            }
            _ => None,
        };

        if let Some(anchor_id) = anchor_id {
            let (existing, origin) = self
                .repository
                .voice_anchor_for_edit(&input.project_id, &branch_id, &anchor_id)
                .await?;
            let owned_by_target_branch = existing.branch_id == branch_id;

            let kind = input.kind.unwrap_or(existing.kind);
            let character_id = if let Some(raw_cid) = input.character_id.as_deref() {
                if raw_cid.trim().is_empty() {
                    None
                } else {
                    Some(raw_cid.trim().to_string())
                }
            } else {
                existing.character_id.clone()
            };
            let scene_id = if let Some(raw_sid) = input.scene_id.as_deref() {
                if raw_sid.trim().is_empty() {
                    None
                } else {
                    Some(raw_sid.trim().to_string())
                }
            } else {
                existing.scene_id.clone()
            };
            let (character_id, scene_id) = self
                .validate_voice_anchor_links(
                    &input.project_id,
                    &branch_id,
                    character_id.as_deref(),
                    scene_id.as_deref(),
                )
                .await?;
            let excerpt = match input.excerpt.as_deref() {
                Some(raw) => normalize_trimmed_bounded(raw, "excerpt", MAX_EXCERPT_CHARS)?,
                None => existing.excerpt.clone(),
            };
            let note = match input.note.as_deref() {
                Some(raw) => normalize_optional_note(Some(raw))?,
                None => existing.note.clone(),
            };
            let previous_text = [
                Some(existing.excerpt.trim()),
                existing.note.as_deref().map(str::trim),
            ];
            let edited_text = [Some(excerpt.trim()), note.as_deref().map(str::trim)];
            let retains_text = edited_text
                .iter()
                .flatten()
                .any(|text| previous_text.contains(&Some(*text)));
            let has_new_text = edited_text
                .iter()
                .flatten()
                .any(|text| !previous_text.contains(&Some(*text)));
            let content_rating = input
                .content_rating
                .filter(|rating| {
                    !retains_text
                        || content_rating_rank(rating)
                            >= content_rating_rank(&existing.content_rating)
                })
                .unwrap_or(existing.content_rating);
            let source_sha256 = anchor_sha256_hex(&excerpt);
            let pinned = input.pinned.unwrap_or(existing.pinned);
            let archived = input.archived.unwrap_or(existing.archived);

            // The old schema allowed duplicate samples. Keep explicit legacy
            // edits possible, but never create a new ambiguous local key.
            let changes_key = existing.kind != kind
                || existing.character_id != character_id
                || existing.source_sha256 != source_sha256;
            if !owned_by_target_branch || changes_key {
                let conflict = self
                    .repository
                    .local_voice_anchor_id(
                        &input.project_id,
                        &branch_id,
                        kind,
                        character_id.as_deref(),
                        &source_sha256,
                    )
                    .await?;
                anyhow::ensure!(
                    conflict.is_none(),
                    "another local voice anchor already uses this kind, character and excerpt"
                );
            }

            if owned_by_target_branch {
                let updated = VoiceAnchor {
                    id: existing.id,
                    project_id: input.project_id,
                    branch_id,
                    kind,
                    character_id,
                    scene_id,
                    content_rating,
                    excerpt,
                    note,
                    source_sha256,
                    pinned,
                    archived,
                    created_at: existing.created_at,
                    updated_at: now,
                };
                let anchor = self
                    .repository
                    .update_voice_anchor(&updated, retains_text, has_new_text)
                    .await?;
                return Ok(SaveVoiceAnchorOutput {
                    anchor,
                    created: false,
                });
            }

            // Preserve parent branch immutability by writing a branch-local override.
            let cloned = VoiceAnchor {
                id: format!("voice_anchor:{}", ulid::Ulid::new()),
                project_id: input.project_id,
                branch_id,
                kind,
                character_id,
                scene_id,
                content_rating,
                excerpt,
                note,
                source_sha256,
                pinned,
                archived,
                created_at: now,
                updated_at: now,
            };
            let anchor = self
                .repository
                .insert_voice_anchor_with_origin(
                    &cloned,
                    Some(origin),
                    retains_text.then_some(existing.id),
                    has_new_text,
                )
                .await?;
            return Ok(SaveVoiceAnchorOutput {
                anchor,
                created: true,
            });
        }

        let kind = input
            .kind
            .ok_or_else(|| anyhow::anyhow!("kind is required when creating a voice anchor"))?;
        let raw_excerpt = input
            .excerpt
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("excerpt is required when creating a voice anchor"))?;
        let excerpt = normalize_trimmed_bounded(raw_excerpt, "excerpt", MAX_EXCERPT_CHARS)?;
        let note = normalize_optional_note(input.note.as_deref())?;
        let (character_id, scene_id) = self
            .validate_voice_anchor_links(
                &input.project_id,
                &branch_id,
                input.character_id.as_deref(),
                input.scene_id.as_deref(),
            )
            .await?;
        let content_rating = input.content_rating.unwrap_or(ContentRating::General);
        let source_sha256 = anchor_sha256_hex(&excerpt);
        let record = VoiceAnchor {
            id: format!("voice_anchor:{}", ulid::Ulid::new()),
            project_id: input.project_id,
            branch_id,
            kind,
            character_id,
            scene_id,
            content_rating,
            excerpt,
            note,
            source_sha256,
            pinned: input.pinned.unwrap_or(false),
            archived: input.archived.unwrap_or(false),
            created_at: now,
            updated_at: now,
        };
        let anchor = self.repository.insert_voice_anchor(&record).await?;
        Ok(SaveVoiceAnchorOutput {
            anchor,
            created: true,
        })
    }

    /// List curated voice anchors visible on a branch (child rows shadow ancestors).
    pub async fn list_voice_anchors(
        &self,
        input: ListVoiceAnchorsInput,
    ) -> Result<ListVoiceAnchorsOutput> {
        let branch_id = self
            .resolve_voice_anchor_branch(&input.project_id, input.branch_id.as_deref())
            .await?;
        let include_archived = input.include_archived.unwrap_or(false);
        let mut anchors = self
            .repository
            .list_voice_anchors_by_project_and_branch(
                &input.project_id,
                &branch_id,
                include_archived,
            )
            .await?;
        if let Some(kind) = input.kind {
            anchors.retain(|a| a.kind == kind);
        }
        if let Some(character_id) = input
            .character_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            anchors.retain(|a| a.character_id.as_deref() == Some(character_id));
        }
        if let Some(max_rating) = input.max_rating.as_ref() {
            let max_rank = content_rating_rank(max_rating);
            anchors.retain(|a| content_rating_rank(&a.content_rating) <= max_rank);
        }
        Ok(ListVoiceAnchorsOutput { branch_id, anchors })
    }

    /// Select rating-cleared `(positive_anchors, anti_examples)` for a scene prompt.
    ///
    /// Explicit anchors are strictly withheld unless `target_rating` is provably
    /// `Explicit` (fail-closed when `target_rating` is `None`). General/Teen/Mature
    /// anchors flow into explicit scenes so offloaded models match the book's voice.
    pub(super) async fn select_voice_anchors_for_scene(
        &self,
        project_id: &str,
        branch_id: &str,
        present_character_ids: &[String],
        target_rating: Option<&ContentRating>,
        has_system_overlay: bool,
        source_cleared: impl Fn(&VoiceAnchor) -> bool,
    ) -> Result<(Vec<VoiceAnchor>, Vec<VoiceAnchor>)> {
        let all = self
            .repository
            .list_voice_anchors_by_project_and_branch(project_id, branch_id, false)
            .await?;
        if all.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }

        let target_is_explicit = target_rating == Some(&ContentRating::Explicit);
        let max_allowed_rank = target_rating
            .map(content_rating_rank)
            .unwrap_or_else(|| content_rating_rank(&ContentRating::Mature));
        let present_set: HashSet<&str> = present_character_ids.iter().map(String::as_str).collect();

        let mut positive = Vec::new();
        let mut anti = Vec::new();

        for anchor in all {
            if !source_cleared(&anchor) {
                continue;
            }
            if anchor.content_rating == ContentRating::Explicit && !target_is_explicit {
                continue;
            }
            if content_rating_rank(&anchor.content_rating) > max_allowed_rank {
                continue;
            }
            if anchor.kind == VoiceAnchorKind::CharacterDialogue
                && anchor
                    .character_id
                    .as_deref()
                    .is_some_and(|id| !present_set.contains(id))
            {
                continue;
            }
            if anchor.kind == VoiceAnchorKind::AntiExample {
                anti.push(anchor);
            } else {
                positive.push(anchor);
            }
        }

        positive.sort_by(|a, b| {
            let a_bucket =
                scene_anchor_priority_bucket(a, &present_set, target_rating, has_system_overlay);
            let b_bucket =
                scene_anchor_priority_bucket(b, &present_set, target_rating, has_system_overlay);
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| a_bucket.cmp(&b_bucket))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        positive.truncate(MAX_POSITIVE_ANCHORS_PER_SCENE);

        anti.sort_by(|a, b| {
            let a_present = a
                .character_id
                .as_deref()
                .is_some_and(|cid| present_set.contains(cid));
            let b_present = b
                .character_id
                .as_deref()
                .is_some_and(|cid| present_set.contains(cid));
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b_present.cmp(&a_present))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        anti.truncate(MAX_ANTI_EXAMPLES_PER_SCENE);

        Ok((positive, anti))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SqlitePool;
    use crate::sqlite::Repository;
    use spindle_core::models::{
        CreateCharacterInput, CreateProjectInput, ReaderContract, SaveSceneDraftInput,
    };
    use tempfile::TempDir;

    async fn setup_service() -> (TempDir, SqliteSpindleService, String, String) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let pool = SqlitePool::open(&db_path).await.unwrap();
        let repo = Repository::new(pool, dir.path().to_path_buf());
        let service = SqliteSpindleService::new(repo);
        let project = service
            .create_project(CreateProjectInput {
                name: "Voice Anchor Test".to_string(),
                project_type: "serial".to_string(),
                genre: "progression fantasy".to_string(),
                reader_contract: ReaderContract {
                    promise: "Sharp banter and earned power".to_string(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        let ch = service
            .create_character(CreateCharacterInput {
                project_id: project.project_id.clone(),
                name: "Kael".to_string(),
                role: "protagonist".to_string(),
                summary: "Sardonic arc-wright.".to_string(),
                realm: None,
                aliases: Vec::new(),
                voice_profile: Default::default(),
                emotional_profile: Default::default(),
                initial_state: None,
            })
            .await
            .unwrap();
        (dir, service, project.project_id, ch.character_id)
    }

    #[tokio::test]
    async fn voice_anchor_crud_branch_override_and_rating_gate() {
        let (_dir, service, project_id, kael_id) = setup_service().await;
        let main_branch = service
            .repository
            .get_active_branch(&project_id)
            .await
            .unwrap();

        let saved_gen = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                kind: Some(VoiceAnchorKind::NarratorVoice),
                character_id: None,
                content_rating: Some(ContentRating::General),
                excerpt: Some(
                    "The ward didn't hum so much as complain under its breath.".to_string(),
                ),
                note: Some("Dry mechanical personification.".to_string()),
                pinned: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(saved_gen.created);

        let saved_explicit = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                kind: Some(VoiceAnchorKind::IntimacyChemistry),
                character_id: Some(kael_id.clone()),
                content_rating: Some(ContentRating::Explicit),
                excerpt: Some(
                    "EXPLICIT_VENICE_ONLY_ANCHOR: skin warm against the scarred workbench."
                        .to_string(),
                ),
                pinned: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(saved_explicit.created);

        let saved_anti = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                kind: Some(VoiceAnchorKind::AntiExample),
                content_rating: Some(ContentRating::General),
                excerpt: Some(
                    "It wasn't fear that gripped him. It was a quiet, terrible resolve."
                        .to_string(),
                ),
                note: Some("Never drop into melodramatic hinges.".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(saved_anti.created);

        // Fail-closed: None target rating must withhold Explicit anchors.
        let (pos_unknown, anti_unknown) = service
            .select_voice_anchors_for_scene(
                &project_id,
                &main_branch.id,
                std::slice::from_ref(&kael_id),
                None,
                false,
                |_| true,
            )
            .await
            .unwrap();
        assert_eq!(pos_unknown.len(), 1);
        assert_eq!(pos_unknown[0].id, saved_gen.anchor.id);
        assert_eq!(anti_unknown.len(), 1);

        // Non-explicit target rating must also withhold Explicit anchors.
        let (pos_mature, _) = service
            .select_voice_anchors_for_scene(
                &project_id,
                &main_branch.id,
                std::slice::from_ref(&kael_id),
                Some(&ContentRating::Mature),
                false,
                |_| true,
            )
            .await
            .unwrap();
        assert!(
            pos_mature
                .iter()
                .all(|a| a.content_rating != ContentRating::Explicit)
        );

        // Explicit target rating (Venice) gets BOTH general narrator voice AND explicit chemistry.
        let (pos_explicit, _) = service
            .select_voice_anchors_for_scene(
                &project_id,
                &main_branch.id,
                std::slice::from_ref(&kael_id),
                Some(&ContentRating::Explicit),
                false,
                |_| true,
            )
            .await
            .unwrap();
        assert_eq!(pos_explicit.len(), 2);

        // Child branch overrides parent anchor without mutating parent branch.
        let child = service
            .repository
            .create_branch(&project_id, &main_branch.id, "alt-tone", "what_if", None)
            .await
            .unwrap();
        let archived_on_child = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                branch_id: Some(child.id.clone()),
                anchor_id: Some(saved_gen.anchor.id.clone()),
                archived: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(archived_on_child.created);
        assert_eq!(archived_on_child.anchor.branch_id, child.id);
        assert!(archived_on_child.anchor.archived);

        // Child hides archived override, while main keeps its pinned general anchor.
        let listed_child = service
            .list_voice_anchors(ListVoiceAnchorsInput {
                project_id: project_id.clone(),
                branch_id: Some(child.id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            !listed_child
                .anchors
                .iter()
                .any(|a| a.source_sha256 == saved_gen.anchor.source_sha256)
        );
        let listed_main = service
            .list_voice_anchors(ListVoiceAnchorsInput {
                project_id: project_id.clone(),
                branch_id: Some(main_branch.id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            listed_main
                .anchors
                .iter()
                .any(|a| a.id == saved_gen.anchor.id && !a.archived)
        );

        // Scene link validation works when a valid scene exists.
        let scene = service
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: "Kael kicked the door latch twice before it gave.".to_string(),
                summary: "Kael enters the workshop.".to_string(),
                content_rating: ContentRating::General,
                authorship: spindle_core::models::DraftAuthorship::Assistant,
                ..Default::default()
            })
            .await
            .unwrap();
        let with_scene = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id,
                kind: Some(VoiceAnchorKind::ActionRhythm),
                scene_id: Some(scene.scene_id.clone()),
                excerpt: Some("Kael kicked the door latch twice before it gave.".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            with_scene.anchor.scene_id.as_deref(),
            Some(scene.scene_id.as_str())
        );
    }

    #[tokio::test]
    async fn editing_inherited_voice_anchor_replaces_it_for_descendants() {
        let (_dir, service, project_id, _) = setup_service().await;
        let main = service
            .repository
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let child = service
            .repository
            .create_branch(&project_id, &main.id, "revised-voice", "what_if", None)
            .await
            .unwrap();
        let grandchild = service
            .repository
            .create_branch(
                &project_id,
                &child.id,
                "revised-voice-sequel",
                "what_if",
                None,
            )
            .await
            .unwrap();
        let original = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                branch_id: Some(main.id.clone()),
                kind: Some(VoiceAnchorKind::NarratorVoice),
                excerpt: Some("The forge held its breath.".to_string()),
                pinned: Some(true),
                ..Default::default()
            })
            .await
            .unwrap()
            .anchor;
        let replacement = service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                branch_id: Some(child.id.clone()),
                anchor_id: Some(original.id.clone()),
                excerpt: Some("Heat clicked inside the cooling forge.".to_string()),
                ..Default::default()
            })
            .await
            .unwrap()
            .anchor;

        for branch_id in [&child.id, &grandchild.id] {
            let listed = service
                .list_voice_anchors(ListVoiceAnchorsInput {
                    project_id: project_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    ..Default::default()
                })
                .await
                .unwrap();
            let (selected, negative) = service
                .select_voice_anchors_for_scene(
                    &project_id,
                    branch_id,
                    &[],
                    Some(&ContentRating::General),
                    false,
                    |_| true,
                )
                .await
                .unwrap();
            assert_eq!(
                listed
                    .anchors
                    .iter()
                    .map(|anchor| anchor.id.as_str())
                    .collect::<Vec<_>>(),
                vec![replacement.id.as_str()],
                "the edited exemplar must replace the inherited one on {branch_id}"
            );
            assert_eq!(
                selected
                    .iter()
                    .map(|anchor| anchor.id.as_str())
                    .collect::<Vec<_>>(),
                vec![replacement.id.as_str()]
            );
            assert!(negative.is_empty());
        }

        let main_anchors = service
            .list_voice_anchors(ListVoiceAnchorsInput {
                project_id: project_id.clone(),
                branch_id: Some(main.id),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(main_anchors.anchors.len(), 1);
        assert_eq!(main_anchors.anchors[0].id, original.id);
        assert_eq!(main_anchors.anchors[0].excerpt, original.excerpt);

        service
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: project_id.clone(),
                branch_id: Some(child.id),
                anchor_id: Some(replacement.id),
                archived: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        let archived = service
            .list_voice_anchors(ListVoiceAnchorsInput {
                project_id,
                branch_id: Some(grandchild.id),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            archived.anchors.is_empty(),
            "archiving the edit must not revive the original"
        );
    }

    fn sample(project: &str, branch: &str, excerpt: &str) -> SaveVoiceAnchorInput {
        SaveVoiceAnchorInput {
            project_id: project.into(),
            branch_id: Some(branch.into()),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            excerpt: Some(excerpt.into()),
            ..Default::default()
        }
    }

    fn edit_sample(project: &str, branch: &str, anchor: &str) -> SaveVoiceAnchorInput {
        SaveVoiceAnchorInput {
            project_id: project.into(),
            branch_id: Some(branch.into()),
            anchor_id: Some(anchor.into()),
            ..Default::default()
        }
    }

    async fn list_samples(
        svc: &SqliteSpindleService,
        project: &str,
        branch: &str,
        archived: bool,
    ) -> Vec<VoiceAnchor> {
        svc.list_voice_anchors(ListVoiceAnchorsInput {
            project_id: project.into(),
            branch_id: Some(branch.into()),
            include_archived: Some(archived),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchors
    }

    #[tokio::test]
    async fn voice_anchor_repeated_parent_handle_patches_nearest_copy_and_never_the_sibling() {
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "child", "what_if", None)
            .await
            .unwrap()
            .id;
        let grandchild = repo
            .create_branch(&project, &child, "grandchild", "what_if", None)
            .await
            .unwrap()
            .id;
        let sibling = repo
            .create_branch(&project, &main, "sibling", "what_if", None)
            .await
            .unwrap()
            .id;
        let root = svc
            .save_voice_anchor(sample(&project, &main, "Rain in the attic."))
            .await
            .unwrap()
            .anchor
            .id;
        let other = svc
            .save_voice_anchor(sample(&project, &main, "Wind in the eaves."))
            .await
            .unwrap()
            .anchor
            .id;
        let first = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("Slate rang overhead.".into()),
                pinned: Some(true),
                note: Some("A short line.".into()),
                content_rating: Some(ContentRating::Teen),
                ..edit_sample(&project, &child, &root)
            })
            .await
            .unwrap();
        assert!(first.created);
        let patched = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                note: Some("A new note.".into()),
                ..edit_sample(&project, &child, &root)
            })
            .await
            .unwrap();
        assert!(!patched.created);
        assert_eq!(patched.anchor.id, first.anchor.id);
        assert_eq!(patched.anchor.excerpt, first.anchor.excerpt);
        assert_eq!(patched.anchor.content_rating, ContentRating::Teen);
        assert!(patched.anchor.pinned);
        let next = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("The slate tiles rattled.".into()),
                ..edit_sample(&project, &grandchild, &root)
            })
            .await
            .unwrap()
            .anchor;
        assert_eq!(next.note.as_deref(), Some("A new note."));
        assert_eq!(next.content_rating, ContentRating::Teen);
        let sibling_copy = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("The attic echoed.".into()),
                ..edit_sample(&project, &sibling, &root)
            })
            .await
            .unwrap()
            .anchor;
        assert!(
            svc.save_voice_anchor(edit_sample(&project, &sibling, &first.anchor.id))
                .await
                .is_err()
        );
        drop(svc);
        let pool = SqlitePool::open(&dir.path().join("test.db")).await.unwrap();
        let reopened = SqliteSpindleService::new(Repository::new(pool, dir.path().to_path_buf()));
        for (branch, expected) in [
            (&main, &root),
            (&child, &first.anchor.id),
            (&grandchild, &next.id),
            (&sibling, &sibling_copy.id),
        ] {
            let anchors = list_samples(&reopened, &project, branch, false).await;
            assert_eq!(anchors.len(), 2);
            assert!(anchors.iter().any(|a| a.id == *expected));
            assert!(anchors.iter().any(|a| a.id == other));
            let (visible, _) = reopened
                .select_voice_anchors_for_scene(
                    &project,
                    branch,
                    &[],
                    Some(&ContentRating::General),
                    false,
                    |_| true,
                )
                .await
                .unwrap();
            if branch == &child || branch == &grandchild {
                assert_eq!(visible.iter().map(|a| &a.id).collect::<Vec<_>>(), [&other]);
            } else {
                assert_eq!(visible.len(), 2);
            }
        }
    }

    #[tokio::test]
    async fn voice_anchor_exact_retry_is_one_local_sample_without_resetting_metadata() {
        let (_dir, svc, project, _) = setup_service().await;
        let main = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        let title = "The loom clicked shut.";
        let input = sample(&project, &main, title);
        let original = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                content_rating: Some(ContentRating::Mature),
                pinned: Some(true),
                note: Some("A quick beat.".into()),
                ..input.clone()
            })
            .await
            .unwrap()
            .anchor;
        let (a, b) = tokio::join!(
            svc.save_voice_anchor(input.clone()),
            svc.save_voice_anchor(input.clone())
        );
        for result in [a.unwrap(), b.unwrap()] {
            assert!(!result.created);
            assert_eq!(result.anchor.id, original.id);
            assert_eq!(result.anchor.content_rating, ContentRating::Mature);
            assert_eq!(result.anchor.note, original.note);
            assert!(result.anchor.pinned);
        }
        let different = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                kind: Some(VoiceAnchorKind::AntiExample),
                ..input
            })
            .await
            .unwrap();
        assert!(different.created);
        assert_eq!(list_samples(&svc, &project, &main, false).await.len(), 2);
    }

    #[tokio::test]
    async fn voice_anchor_edit_archive_rewind_and_restore_keep_the_same_origin() {
        use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "child", "what_if", None)
            .await
            .unwrap()
            .id;
        let root = svc
            .save_voice_anchor(sample(&project, &main, "The mast shook."))
            .await
            .unwrap()
            .anchor;
        repo.switch_active_branch(&project, &child).await.unwrap();
        let copied = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("The mast bent.".into()),
                ..edit_sample(&project, &child, &root.id)
            })
            .await
            .unwrap()
            .anchor;
        let point = svc
            .create_save_point(CreateSavePointInput {
                project_id: project.clone(),
                name: "Before archive".into(),
                description: None,
            })
            .await
            .unwrap();
        let (path, mut payload) = checkpoint_json(&svc, &point.save_point_id).await;
        assert_eq!(payload["dependency_manifest_version"], 3);
        assert_eq!(
            payload["tables"]["voice_anchor"][0]["origin_anchor_id"],
            root.id
        );
        svc.save_voice_anchor(SaveVoiceAnchorInput {
            archived: Some(true),
            ..edit_sample(&project, &child, &copied.id)
        })
        .await
        .unwrap();
        assert!(list_samples(&svc, &project, &child, false).await.is_empty());
        let archived = list_samples(&svc, &project, &child, true).await;
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].id, copied.id);
        assert!(archived[0].archived);
        let current_restore = svc
            .restore_save_point(RestoreSavePointInput {
                project_id: project.clone(),
                save_point_id: point.save_point_id.clone(),
            })
            .await
            .unwrap();
        assert_eq!(
            list_samples(&svc, &project, &child, false).await,
            std::slice::from_ref(&copied)
        );
        svc.restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: current_restore.backup_save_point_id,
        })
        .await
        .unwrap();
        assert!(list_samples(&svc, &project, &child, false).await.is_empty());

        // Intermediate development files already carrying the full column set
        // can retain their explicit origins under dependency manifest 1.
        payload["dependency_manifest_version"] = serde_json::json!(1);
        replace_checkpoint_fixture(&svc, &point.save_point_id, &path, &payload).await;
        svc.restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        assert_eq!(
            list_samples(&svc, &project, &child, false).await,
            std::slice::from_ref(&copied)
        );
        assert_eq!(
            list_samples(&svc, &project, &main, false).await,
            std::slice::from_ref(&root)
        );
        let retry = svc
            .save_voice_anchor(edit_sample(&project, &child, &root.id))
            .await
            .unwrap();
        assert!(!retry.created);
        assert_eq!(retry.anchor.id, copied.id);
    }

    #[tokio::test]
    async fn voice_anchor_edit_cannot_collapse_two_independent_local_samples() {
        let (_dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "new", "what_if", None)
            .await
            .unwrap()
            .id;
        let a = svc
            .save_voice_anchor(sample(&project, &main, "A low whistle."))
            .await
            .unwrap()
            .anchor;
        let b = svc
            .save_voice_anchor(sample(&project, &main, "A high bell."))
            .await
            .unwrap()
            .anchor;
        let c = svc
            .save_voice_anchor(sample(&project, &child, "A bronze gong."))
            .await
            .unwrap()
            .anchor;
        for (branch, conflict) in [(&main, &b), (&child, &c)] {
            let before = list_samples(&svc, &project, branch, true).await;
            let result = svc
                .save_voice_anchor(SaveVoiceAnchorInput {
                    excerpt: Some(format!(" {} ", conflict.excerpt)),
                    ..edit_sample(&project, branch, &a.id)
                })
                .await;
            assert!(
                result.is_err(),
                "created a duplicate local key for {branch}"
            );
            assert_eq!(list_samples(&svc, &project, branch, true).await, before);
        }
    }

    #[tokio::test]
    async fn voice_anchor_concurrent_first_save_and_override_each_claim_one_row() {
        let (dir, svc, project, _) = setup_service().await;
        let peer = SqliteSpindleService::new(Repository::new(
            SqlitePool::open(&dir.path().join("test.db")).await.unwrap(),
            dir.path().to_path_buf(),
        ));
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "new", "what_if", None)
            .await
            .unwrap()
            .id;
        let request = sample(&project, &main, "A soft hum.");
        let (a, b) = tokio::join!(
            svc.save_voice_anchor(request.clone()),
            peer.save_voice_anchor(request)
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_ne!(a.created, b.created);
        assert_eq!(a.anchor.id, b.anchor.id);
        let edit = edit_sample(&project, &child, &a.anchor.id);
        let (a, b) = tokio::join!(
            svc.save_voice_anchor(SaveVoiceAnchorInput {
                note: Some("Steady.".into()),
                ..edit.clone()
            }),
            peer.save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("The hum swelled.".into()),
                ..edit
            })
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_ne!(a.created, b.created);
        assert_eq!(a.anchor.id, b.anchor.id);
        let current = list_samples(&peer, &project, &child, true).await;
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].note.as_deref(), Some("Steady."));
        assert_eq!(current[0].excerpt, "The hum swelled.");
        assert_eq!(
            list_samples(&svc, &project, &main, true).await[0].excerpt,
            "A soft hum."
        );
    }

    #[tokio::test]
    async fn voice_anchor_ambiguous_legacy_duplicates_require_id_without_rewriting_history() {
        let (_dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let request = sample(&project, &main, "A rest between measures.");
        let original = svc.save_voice_anchor(request.clone()).await.unwrap().anchor;
        // The previous schema allowed this exact duplicate, with a different ID.
        let second = repo
            .insert_voice_anchor(&VoiceAnchor {
                id: "voice_anchor:legacy-second".into(),
                ..original.clone()
            })
            .await
            .unwrap();
        let before = list_samples(&svc, &project, &main, true).await;
        assert_eq!(before.len(), 2);
        assert!(
            svc.save_voice_anchor(request)
                .await
                .unwrap_err()
                .to_string()
                .contains("anchor_id")
        );
        assert_eq!(before, list_samples(&svc, &project, &main, true).await);
        let edit = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                note: Some("Keep the pause.".into()),
                ..edit_sample(&project, &main, &second.id)
            })
            .await
            .unwrap();
        assert_eq!(edit.anchor.id, second.id);
        assert_eq!(edit.anchor.note.as_deref(), Some("Keep the pause."));
        assert_eq!(
            repo.get_voice_anchor(&project, &original.id).await.unwrap(),
            Some(original)
        );
    }

    #[tokio::test]
    async fn voice_anchor_list_and_drafting_packet_use_the_same_revision_after_parent_edits() {
        use spindle_core::models::PrepareSceneInput;
        let (_dir, svc, project, character) = setup_service().await;
        let location = svc
            .create_location(spindle_core::models::CreateLocationInput {
                project_id: project.clone(),
                name: "Theatre".into(),
                kind: "hall".into(),
                realm: None,
                summary: "An empty stage.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "child", "what_if", None)
            .await
            .unwrap()
            .id;
        let root = svc
            .save_voice_anchor(sample(&project, &main, "A dull thump."))
            .await
            .unwrap()
            .anchor;
        let moved = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("A muffled drumbeat.".into()),
                ..edit_sample(&project, &child, &root.id)
            })
            .await
            .unwrap()
            .anchor;
        svc.save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some("A single sharp crack.".into()),
            pinned: Some(true),
            ..edit_sample(&project, &main, &root.id)
        })
        .await
        .unwrap();
        for archived in [false, true] {
            if archived {
                svc.save_voice_anchor(SaveVoiceAnchorInput {
                    archived: Some(true),
                    ..edit_sample(&project, &child, &root.id)
                })
                .await
                .unwrap();
            }
            let visible = list_samples(&svc, &project, &child, false).await;
            assert_eq!(visible.len(), usize::from(!archived));
            if !archived {
                assert_eq!(visible[0], moved);
            }
            let prepared = Box::pin(svc.prepare_scene(PrepareSceneInput {
                project_id: project.clone(),
                branch_id: Some(child.clone()),
                book_number: Some(1),
                chapter_number: Some(1),
                scene_order: Some(1),
                location_id: Some(location.location_id.clone()),
                character_ids: vec![character.clone()],
                ..Default::default()
            }))
            .await
            .unwrap();
            let exemplars = prepared.drafting_packet_v1.unwrap().voice.exemplars;
            assert_eq!(exemplars.len(), visible.len());
            for (example, sample) in exemplars.iter().zip(&visible) {
                assert_eq!(example.item.text, sample.excerpt);
                assert_eq!(example.item.source.branch_id, sample.branch_id);
                assert_eq!(example.item.source.revision_hash, sample.source_sha256);
            }
        }
    }

    async fn reopen_voice_service(dir: &TempDir) -> SqliteSpindleService {
        let pool = SqlitePool::open(&dir.path().join("test.db")).await.unwrap();
        SqliteSpindleService::new(Repository::new(pool, dir.path().into()))
    }

    async fn checkpoint_json(
        svc: &SqliteSpindleService,
        save_point: &str,
    ) -> (std::path::PathBuf, serde_json::Value) {
        let repo = svc.repository();
        let row = repo.get_save_point(save_point).await.unwrap();
        let path = repo.data_dir().join(row.snapshot_file_path.unwrap());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            row.snapshot_sha256.as_deref(),
            Some(crate::sqlite::import::sha256_hex(&bytes).as_str())
        );
        (path, serde_json::from_slice(&bytes).unwrap())
    }

    async fn replace_checkpoint_fixture(
        svc: &SqliteSpindleService,
        save_point: &str,
        path: &std::path::Path,
        payload: &serde_json::Value,
    ) {
        let bytes = serde_json::to_vec_pretty(payload).unwrap();
        let hash = crate::sqlite::import::sha256_hex(&bytes);
        let format = payload["format"].as_str().unwrap().to_owned();
        std::fs::write(path, bytes).unwrap();
        let id = save_point.to_owned();
        svc.repository()
            .pool()
            .write(move |db| {
                db.execute(
                    "UPDATE save_point SET snapshot_format = ?1, snapshot_sha256 = ?2 WHERE id = ?3",
                    [format, hash, id],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn voice_anchor_legacy_orphan_checkpoint_adopts_exact_preimage_only() {
        use spindle_core::models::CreateSavePointInput;
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let branch = repo.get_active_branch(&project).await.unwrap().id;
        let anchor = svc
            .save_voice_anchor(sample(&project, &branch, "A dark attic."))
            .await
            .unwrap()
            .anchor;
        let input = CreateSavePointInput {
            project_id: project.clone(),
            name: "Interrupted old save point".into(),
            description: None,
        };
        let pre_image = repo
            .capture_branch_pre_image(&project, Some(&branch), None)
            .await
            .unwrap();
        let id = format!("save_point:{}", ulid::Ulid::new());
        let file = svc
            .publish_save_point_file(&pre_image, &id, input.name.clone(), None)
            .unwrap();
        let path = repo.data_dir().join(file.relative_path);
        let mut payload: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        payload["dependency_manifest_version"] = serde_json::json!(1);
        payload["tables"]["voice_anchor"][0]
            .as_object_mut()
            .unwrap()
            .remove("origin_anchor_id")
            .unwrap();
        let compatible = serde_json::to_vec_pretty(&payload).unwrap();
        payload["tables"]["voice_anchor"][0]["excerpt"] = serde_json::json!("Different excerpt.");
        let corrupt = serde_json::to_vec_pretty(&payload).unwrap();
        std::fs::write(&path, &corrupt).unwrap();
        assert!(
            svc.create_save_point_with_id(input.clone(), Some(&branch), &id)
                .await
                .is_err()
        );
        assert!(repo.find_save_point(&id).await.unwrap().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);

        std::fs::write(&path, &compatible).unwrap();
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        for _ in 0..2 {
            let saved = svc
                .create_save_point_with_id(input.clone(), Some(&branch), &id)
                .await
                .unwrap();
            assert_eq!(saved.save_point_id, id);
            assert_eq!(saved.branch_id, branch);
        }
        assert_eq!(std::fs::read(&path).unwrap(), compatible);
        assert_eq!(
            checkpoint_json(&svc, &id).await.1["dependency_manifest_version"],
            1
        );
        assert_eq!(list_samples(&svc, &project, &branch, true).await, [anchor]);
    }

    #[tokio::test]
    async fn voice_anchor_v2_corrupt_manifest_fails_restore_and_publication_retry() {
        use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
        let (dir, svc, project, _) = setup_service().await;
        let branch = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        for excerpt in ["A dropped lantern.", "A dark attic."] {
            svc.save_voice_anchor(sample(&project, &branch, excerpt))
                .await
                .unwrap();
        }
        let input = CreateSavePointInput {
            project_id: project.clone(),
            name: "Original checkpoint".into(),
            description: None,
        };
        let point = svc
            .create_save_point(input.clone())
            .await
            .unwrap()
            .save_point_id;
        let (path, intact) = checkpoint_json(&svc, &point).await;
        let live = svc
            .save_voice_anchor(sample(&project, &branch, "Later voice anchor."))
            .await
            .unwrap()
            .anchor;
        let mut malformed = Vec::new();
        let mut snapshot = intact.clone();
        snapshot["dependency_manifest_version"] = serde_json::json!(99);
        malformed.push(("unknown manifest", snapshot));
        let mut snapshot = intact.clone();
        snapshot["dependency_manifest_version"] = serde_json::json!(1);
        snapshot["tables"]["voice_anchor"][0]
            .as_object_mut()
            .unwrap()
            .remove("origin_anchor_id")
            .unwrap();
        malformed.push(("mixed manifest 1 voice rows", snapshot));
        let mut snapshot = intact.clone();
        snapshot["dependency_manifest_version"] = serde_json::json!(2);
        for row in snapshot["tables"]["voice_anchor"].as_array_mut().unwrap() {
            row.as_object_mut()
                .unwrap()
                .remove("origin_anchor_id")
                .unwrap();
        }
        malformed.push(("origin omitted in manifest 2", snapshot.clone()));
        snapshot["dependency_manifest_version"] = serde_json::json!(1);
        snapshot["tables"]["voice_anchor"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_sha256")
            .unwrap();
        malformed.push(("other column omitted in manifest 1", snapshot));

        let mut accepted = Vec::new();
        for (case, payload) in malformed {
            replace_checkpoint_fixture(&svc, &point, &path, &payload).await;
            if svc
                .create_save_point_with_id(input.clone(), Some(&branch), &point)
                .await
                .is_ok()
            {
                accepted.push((case, "retry"));
            }
            if svc
                .restore_save_point(RestoreSavePointInput {
                    project_id: project.clone(),
                    save_point_id: point.clone(),
                })
                .await
                .is_ok()
            {
                accepted.push((case, "restore"));
            }
        }
        assert!(
            accepted.is_empty(),
            "accepted corrupt checkpoint: {accepted:?}"
        );
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        let anchors = list_samples(&svc, &project, &branch, true).await;
        assert_eq!(anchors.len(), 3);
        assert!(anchors.contains(&live));
        assert_eq!(
            svc.repository()
                .list_all_save_points(&project)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[tokio::test]
    async fn voice_anchor_v66_v2_save_point_restores_on_v67() {
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let original = svc
            .save_voice_anchor(sample(&project, &main, "Old excerpt."))
            .await
            .unwrap()
            .anchor;
        let pool = repo.pool();
        pool.write(|db| {
            db.execute_batch(
                "DROP INDEX idx_voice_anchor_origin; ALTER TABLE voice_anchor DROP COLUMN origin_anchor_id;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
        use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
        let request = CreateSavePointInput {
            project_id: project.clone(),
            name: "V66 save point".into(),
            description: None,
        };
        let before = svc.create_save_point(request.clone()).await.unwrap();
        let (path, mut payload) = checkpoint_json(&svc, &before.save_point_id).await;
        assert!(
            payload["tables"]["voice_anchor"][0]
                .get("origin_anchor_id")
                .is_none()
        );
        payload["dependency_manifest_version"] = serde_json::json!(1);
        replace_checkpoint_fixture(&svc, &before.save_point_id, &path, &payload).await;
        pool.write(|db| {
            db.execute_batch(include_str!(
                "../../../migrations/V0067__voice_anchor_origin.sql"
            ))?;
            Ok(())
        })
        .await
        .unwrap();
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        let archived = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("New excerpt.".into()),
                archived: Some(true),
                ..edit_sample(&project, &main, &original.id)
            })
            .await
            .unwrap()
            .anchor;
        assert!(list_samples(&svc, &project, &main, false).await.is_empty());
        assert_eq!(
            svc.create_save_point_with_id(request, Some(&main), &before.save_point_id)
                .await
                .unwrap()
                .save_point_id,
            before.save_point_id
        );
        let restore = svc
            .restore_save_point(RestoreSavePointInput {
                project_id: project.clone(),
                save_point_id: before.save_point_id.clone(),
            })
            .await;
        assert!(
            restore.is_ok(),
            "pre-upgrade checkpoint must restore: {restore:#?}"
        );
        let restore = restore.unwrap();
        assert_eq!(restore.status, "restored");
        assert_eq!(list_samples(&svc, &project, &main, false).await, [original]);
        assert_eq!(
            checkpoint_json(&svc, &before.save_point_id).await.1,
            payload
        );
        let (_, backup) = checkpoint_json(&svc, &restore.backup_save_point_id).await;
        assert_eq!(backup["dependency_manifest_version"], 3);
        assert_eq!(
            backup["tables"]["voice_anchor"][0].get("origin_anchor_id"),
            Some(&serde_json::Value::Null)
        );
        svc.restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: restore.backup_save_point_id,
        })
        .await
        .unwrap();
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        assert!(list_samples(&svc, &project, &main, false).await.is_empty());
        assert_eq!(list_samples(&svc, &project, &main, true).await, [archived]);
    }

    #[tokio::test]
    async fn voice_anchor_original_handle_remains_valid_after_parent_rewinds() {
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "child", "what_if", None)
            .await
            .unwrap()
            .id;
        let sibling = repo
            .create_branch(&project, &main, "sibling", "what_if", None)
            .await
            .unwrap()
            .id;
        use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
        let before = svc
            .create_save_point(CreateSavePointInput {
                project_id: project.clone(),
                name: "Before original".into(),
                description: None,
            })
            .await
            .unwrap();
        let independent = svc
            .save_voice_anchor(sample(&project, &sibling, "Child excerpt."))
            .await
            .unwrap()
            .anchor;
        let original = svc
            .save_voice_anchor(sample(&project, &main, "Old excerpt."))
            .await
            .unwrap()
            .anchor;
        let child_patch = SaveVoiceAnchorInput {
            excerpt: Some("Child excerpt.".into()),
            ..edit_sample(&project, &child, &original.id)
        };
        let overridden = svc
            .save_voice_anchor(child_patch.clone())
            .await
            .unwrap()
            .anchor;
        svc.restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: before.save_point_id,
        })
        .await
        .unwrap();
        assert!(list_samples(&svc, &project, &main, true).await.is_empty());
        assert_eq!(
            list_samples(&svc, &project, &child, true).await,
            std::slice::from_ref(&overridden)
        );
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        let retried = svc.save_voice_anchor(child_patch).await;
        assert!(
            retried.is_ok(),
            "the stable origin still names the live child override: {retried:#?}"
        );
        let retried = retried.unwrap();
        assert!(!retried.created);
        assert_eq!(retried.anchor.id, overridden.id);
        for id in [&original.id, &overridden.id] {
            assert!(
                svc.save_voice_anchor(edit_sample(&project, &sibling, id))
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            list_samples(&svc, &project, &sibling, true).await,
            [independent]
        );
    }

    #[tokio::test]
    async fn voice_anchor_shipped_v1_restore_preserves_live_lineage() {
        use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project).await.unwrap().id;
        let child = repo
            .create_branch(&project, &main, "child", "what_if", None)
            .await
            .unwrap()
            .id;
        repo.switch_active_branch(&project, &child).await.unwrap();
        let root = svc
            .save_voice_anchor(sample(&project, &main, "Root excerpt."))
            .await
            .unwrap()
            .anchor;
        let original = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some("Child excerpt.".into()),
                ..edit_sample(&project, &child, &root.id)
            })
            .await
            .unwrap()
            .anchor;
        let point = svc
            .create_save_point(CreateSavePointInput {
                project_id: project.clone(),
                name: "V1 snapshot row".into(),
                description: None,
            })
            .await
            .unwrap();
        let payload = svc
            .build_project_export_payload(
                &project,
                "spindle-save-point-v1",
                std::collections::BTreeMap::from([(
                    "save_point_id".into(),
                    serde_json::json!(point.save_point_id),
                )]),
            )
            .await
            .unwrap()
            .payload;
        assert!(payload["tables"].get("voice_anchor").is_none());
        let (path, _) = checkpoint_json(&svc, &point.save_point_id).await;
        replace_checkpoint_fixture(&svc, &point.save_point_id, &path, &payload).await;
        svc.restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        assert_eq!(list_samples(&svc, &project, &main, true).await, [root]);
        assert_eq!(list_samples(&svc, &project, &child, true).await, [original]);
    }

    #[tokio::test]
    async fn registered_retry_and_restore_reject_a_voice_row_from_another_branch() {
        use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
        let (dir, svc, project, _) = setup_service().await;
        let repo = svc.repository();
        let branch = repo.get_active_branch(&project).await.unwrap().id;
        let sibling = repo
            .create_branch(&project, &branch, "sibling", "what_if", None)
            .await
            .unwrap()
            .id;
        let live = svc
            .save_voice_anchor(sample(&project, &branch, "Main excerpt."))
            .await
            .unwrap()
            .anchor;
        let unrelated = svc
            .save_voice_anchor(sample(&project, &sibling, "Sibling excerpt."))
            .await
            .unwrap()
            .anchor;
        let request = CreateSavePointInput {
            project_id: project.clone(),
            name: "Checkpoint with an immutable row owner".into(),
            description: None,
        };
        let point = svc
            .create_save_point(request.clone())
            .await
            .unwrap()
            .save_point_id;
        let (path, mut payload) = checkpoint_json(&svc, &point).await;
        assert_eq!(payload["dependency_manifest_version"], 3);
        payload["tables"]["voice_anchor"][0]["branch_id"] = serde_json::json!(sibling);
        replace_checkpoint_fixture(&svc, &point, &path, &payload).await;
        let retry = svc
            .create_save_point_with_id(request, Some(&branch), &point)
            .await;
        let restore = svc
            .restore_save_point(RestoreSavePointInput {
                project_id: project.clone(),
                save_point_id: point,
            })
            .await;
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        assert_eq!(
            list_samples(&svc, &project, &branch, true).await,
            std::slice::from_ref(&live)
        );
        let descendant = list_samples(&svc, &project, &sibling, true).await;
        assert_eq!(descendant.len(), 2);
        assert!(descendant.contains(&live));
        assert!(descendant.contains(&unrelated));
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        assert!(
            format!("{restore:#?}").contains("inconsistent branch ownership"),
            "{restore:#?}"
        );
        assert!(
            retry.is_err(),
            "registered retry accepted foreign voice row: {retry:#?}"
        );
    }

    #[tokio::test]
    async fn contextual_voice_samples_are_counted_or_trimmed_with_the_packet() {
        use spindle_core::models::{
            ContextFormat, CreateLocationInput, GetSceneContextInput, WorldStateInput,
        };
        let (_tmp, svc, pid, character_id) = setup_service().await;
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: pid.clone(),
                name: "Ash Gate".into(),
                kind: "fortress".into(),
                realm: None,
                summary: "Blackened wall.".into(),
                initial_state: WorldStateInput::default(),
            })
            .await
            .unwrap();
        let input = GetSceneContextInput {
            project_id: pid.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id],
            max_character_count: None,
            location_id: loc.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: Some(1800),
            token_budget: None,
            sections: None,
        };
        let before = svc.get_scene_context(input.clone()).await.unwrap();
        for n in 1..=5 {
            svc.save_voice_anchor(SaveVoiceAnchorInput {
                project_id: pid.clone(),
                kind: Some(VoiceAnchorKind::NarratorVoice),
                excerpt: Some(format!("Watch {n}. {}", "The gate was shut. ".repeat(100))),
                pinned: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        }
        let after = svc.get_scene_context(input).await.unwrap();
        let added: usize = after
            .voice_samples
            .iter()
            .filter(|a| a.source.starts_with("voice_anchor:"))
            .map(|a| a.excerpt.len())
            .sum();
        assert!(
            added == 0 || after.budget.estimated_tokens != before.budget.estimated_tokens,
            "Context added {added} bytes of optional samples with unchanged estimate {:?}",
            before.budget
        );
    }

    async fn voice_budget_input(
        svc: &SqliteSpindleService,
        project: &str,
        character: &str,
    ) -> spindle_core::models::GetSceneContextInput {
        use spindle_core::models::{ContextFormat, CreateLocationInput, GetSceneContextInput};
        let location = svc
            .create_location(CreateLocationInput {
                project_id: project.into(),
                name: "Ash Gate".into(),
                kind: "fortress".into(),
                realm: None,
                summary: "Blackened wall.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();
        GetSceneContextInput {
            project_id: project.into(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character.into()],
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(16_000),
            token_budget: None,
            sections: None,
        }
    }

    #[tokio::test]
    async fn voice_budget_keeps_the_same_complete_samples_in_structured_and_rendered_context() {
        use spindle_core::models::ContextFormat;
        let (dir, svc, project, character) = setup_service().await;
        let input = voice_budget_input(&svc, &project, &character).await;
        let main = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        let mut baselines = Vec::new();
        for format in [ContextFormat::Markdown, ContextFormat::Json] {
            let mut request = input.clone();
            request.format = Some(format);
            let empty = svc
                .get_scene_context_envelope(request.clone())
                .await
                .unwrap();
            assert!(empty.voice_samples.is_empty());
            request.budget_tokens = Some(empty.budget.estimated_tokens + 220);
            assert!(
                svc.get_scene_context_envelope(request.clone())
                    .await
                    .unwrap()
                    .voice_samples
                    .is_empty()
            );
            baselines.push((format, request, empty));
        }

        let first = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                pinned: Some(true),
                ..sample(
                    &project,
                    &main,
                    &format!("The keeper spoke. {}", "夜明け、門が軋む。".repeat(55)),
                )
            })
            .await
            .unwrap()
            .anchor;
        for (format, tight, _) in &baselines {
            for budget in [tight.budget_tokens, input.budget_tokens] {
                let context = svc
                    .get_scene_context_envelope(spindle_core::models::GetSceneContextInput {
                        format: Some(*format),
                        budget_tokens: budget,
                        ..input.clone()
                    })
                    .await
                    .unwrap();
                assert_eq!(context.voice_samples.len(), 1);
                assert_eq!(context.voice_samples[0].excerpt, first.excerpt);
            }
        }
        let mut saved = vec![first];
        for n in 1..=4 {
            saved.push(
                svc.save_voice_anchor(sample(
                    &project,
                    &main,
                    &format!(
                        "Watcher {n}. {}",
                        "A distant bell folded into silence. ".repeat(53)
                    ),
                ))
                .await
                .unwrap()
                .anchor,
            );
        }
        drop(svc);
        let svc = reopen_voice_service(&dir).await;

        for (format, tight, empty) in baselines {
            let generous = svc
                .get_scene_context_envelope(spindle_core::models::GetSceneContextInput {
                    format: Some(format),
                    ..input.clone()
                })
                .await
                .unwrap();
            let context = svc.get_scene_context_envelope(tight.clone()).await.unwrap();
            assert_eq!(generous.voice_samples.len(), 5);
            assert_eq!(
                context.voice_samples.len(),
                1,
                "the pinned multibyte anchor must fit without its lower-priority peers"
            );
            assert_eq!(context.voice_samples[0].excerpt, saved[0].excerpt);
            assert_eq!(
                context.voice_samples[0].source,
                generous.voice_samples[0].source
            );
            assert!(context.budget.estimated_tokens > empty.budget.estimated_tokens);
            assert!(context.budget.estimated_tokens <= tight.budget_tokens.unwrap());
            assert_eq!(
                serde_json::to_value(&context.budget).unwrap()["voice_samples_omitted"],
                4
            );
            assert!(
                serde_json::to_value(&generous.budget)
                    .unwrap()
                    .get("voice_samples_omitted")
                    .is_none()
            );
            for result in [&context, &generous] {
                if let Some(markdown) = &result.context_markdown {
                    assert_eq!(result.budget.estimated_tokens, markdown.chars().count() / 4);
                }
                for anchor in &saved {
                    let source = format!("voice_anchor:{}", anchor.id);
                    let kept = result
                        .voice_samples
                        .iter()
                        .any(|sample| sample.source == source);
                    assert_eq!(result.standards.contains(&anchor.excerpt), kept);
                    if let Some(markdown) = &result.context_markdown {
                        assert_eq!(markdown.contains(&anchor.excerpt), kept);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn voice_budget_preserves_mandatory_context_without_spending_overflow_on_samples() {
        use spindle_core::models::CreateWorldRuleInput;
        let (_dir, svc, project, character) = setup_service().await;
        let mut request = voice_budget_input(&svc, &project, &character).await;
        request.budget_tokens = Some(120);
        let statement = "Keep every established detail about the Ash Gate intact. ".repeat(110);
        svc.create_world_rule(CreateWorldRuleInput {
            project_id: project.clone(),
            rule_name: "Ash Gate dossier".into(),
            rule_type: "lore".into(),
            description: statement.clone(),
            scan_pattern: None,
            relevance_tags: Vec::new(),
            established_in: None,
        })
        .await
        .unwrap();
        let empty = svc
            .get_scene_context_envelope(request.clone())
            .await
            .unwrap();
        let main = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        let excerpt = "A brass latch. An empty hall.";
        svc.save_voice_anchor(sample(&project, &main, excerpt))
            .await
            .unwrap();
        let context = svc.get_scene_context_envelope(request).await.unwrap();
        assert!(
            context
                .hard_constraints
                .iter()
                .any(|constraint| constraint.statement == statement)
        );
        let markdown = context.context_markdown.unwrap();
        assert!(markdown.contains(&statement));
        assert!(context.budget.token_budget.unwrap() > 120);
        assert!(context.voice_samples.is_empty());
        assert!(!markdown.contains(excerpt));
        assert!(!context.standards.contains(excerpt));
        assert_eq!(
            context.budget.estimated_tokens,
            empty.budget.estimated_tokens
        );
        assert_eq!(
            serde_json::to_value(&context.budget).unwrap()["voice_samples_omitted"],
            1
        );
    }

    struct VoiceBudgetTokenizer;

    impl crate::drafting::DraftTokenizer for VoiceBudgetTokenizer {
        fn id(&self) -> &str {
            "voice-budget-test"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn supports_model(&self, model: &str) -> bool {
            model == "fixture"
        }
        fn count_text(&self, text: &str) -> Result<usize, String> {
            Ok(text.chars().count().div_ceil(4))
        }
        fn count_messages(
            &self,
            messages: &crate::drafting::DraftMessages,
        ) -> Result<usize, String> {
            Ok(self.count_text(&messages.system)? + self.count_text(&messages.user)? + 6)
        }
    }

    #[tokio::test]
    async fn voice_budget_prepared_prompt_charges_exemplars_once_and_preserves_branch_visibility() {
        use spindle_core::models::PrepareSceneInput;
        let (dir, svc, project, character) = setup_service().await;
        let context_request = voice_budget_input(&svc, &project, &character).await;
        let main = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        let child = svc
            .repository()
            .create_branch(&project, &main, "voice budget child", "what_if", None)
            .await
            .unwrap()
            .id;
        let request = PrepareSceneInput {
            project_id: project.clone(),
            branch_id: Some(child.clone()),
            book_number: Some(1),
            chapter_number: Some(1),
            scene_order: Some(1),
            location_id: Some(context_request.location_id.clone()),
            character_ids: vec![character],
            budget_tokens: Some(16_000),
            ..Default::default()
        };
        let before = Box::pin(svc.prepare_scene(request.clone())).await.unwrap();
        assert!(before.voice_samples.is_empty());
        assert!(before.drafting_packet_v1.is_some());
        let original = svc
            .save_voice_anchor(sample(&project, &main, "Never revive the ancestor's line."))
            .await
            .unwrap()
            .anchor;
        let excerpt = format!("At the threshold. {}", "夜明けを待つ。".repeat(80));
        let live = svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some(excerpt.clone()),
                pinned: Some(true),
                ..edit_sample(&project, &child, &original.id)
            })
            .await
            .unwrap()
            .anchor;
        let hidden = "This rating does not fit the scene.";
        svc.save_voice_anchor(SaveVoiceAnchorInput {
            content_rating: Some(ContentRating::Explicit),
            ..sample(&project, &main, hidden)
        })
        .await
        .unwrap();
        drop(svc);
        let svc = reopen_voice_service(&dir).await;
        svc.repository()
            .switch_active_branch(&project, &child)
            .await
            .unwrap();
        let context = svc
            .get_scene_context_envelope(context_request.clone())
            .await
            .unwrap();
        let markdown = context.context_markdown.unwrap();
        let start = markdown.find("\n\n## voice_samples\n").unwrap();
        let end = markdown[start + 2..].find("\n\n").unwrap() + start + 2;
        let public_cost = markdown[start..end].chars().count() / 4;
        let prepared = Box::pin(svc.prepare_scene(request.clone())).await.unwrap();
        assert_eq!(prepared.voice_samples.len(), 1);
        assert_eq!(prepared.voice_samples[0].excerpt, excerpt);
        let charged = prepared.coverage.estimated_tokens - before.coverage.estimated_tokens;
        let packet = prepared.drafting_packet_v1.unwrap();
        assert_eq!(packet.voice.exemplars.len(), 1);
        let exemplar = &packet.voice.exemplars[0];
        assert_eq!(exemplar.item.text, excerpt);
        assert_eq!(exemplar.item.source.branch_id, child);
        assert_eq!(exemplar.item.source.revision_hash, live.source_sha256);
        let budget = crate::drafting::PacketBudget::scene_default("fixture".into(), 32_000);
        let prompt = crate::drafting::assemble_packet(packet, &budget, Some(&VoiceBudgetTokenizer))
            .unwrap()
            .messages
            .user;
        let baseline = crate::drafting::assemble_packet(
            before.drafting_packet_v1.unwrap(),
            &budget,
            Some(&VoiceBudgetTokenizer),
        )
        .unwrap()
        .messages
        .user;
        let native_cost = (prompt.chars().count() - baseline.chars().count()).div_ceil(4);
        let wanted_cost = public_cost.max(native_cost);
        assert_eq!(charged, wanted_cost);
        assert_eq!(prompt.matches(&excerpt).count(), 1);
        assert!(!prompt.contains(&original.excerpt));
        assert!(!prompt.contains(hidden));

        let lower = svc
            .save_voice_anchor(sample(
                &project,
                &main,
                &format!("The unpinned inheritance. {}", "Another bell. ".repeat(110)),
            ))
            .await
            .unwrap()
            .anchor;
        let tight_budget = before.coverage.estimated_tokens + wanted_cost;
        let tight = Box::pin(svc.prepare_scene(PrepareSceneInput {
            budget_tokens: Some(tight_budget),
            ..request.clone()
        }))
        .await
        .unwrap();
        assert_eq!(tight.coverage.estimated_tokens, tight_budget);
        assert_eq!(tight.coverage.voice_samples_omitted, Some(1));
        assert!(
            tight
                .coverage
                .included_sections
                .iter()
                .any(|s| s == "voice_samples")
        );
        assert!(
            tight
                .coverage
                .truncated_sections
                .iter()
                .any(|s| s == "voice_samples")
        );
        assert_eq!(tight.voice_samples.len(), 1);
        assert_eq!(tight.voice_samples[0].excerpt, excerpt);
        let packet = tight.drafting_packet_v1.unwrap();
        assert_eq!(packet.voice.exemplars.len(), 1);
        assert_eq!(packet.voice.exemplars[0].item.text, excerpt);
        let omitted_source = format!("voice_anchor:{}", lower.id);
        assert!(
            packet
                .source_versions
                .iter()
                .all(|source| source.source_id != omitted_source)
        );
        let tight_prompt =
            crate::drafting::assemble_packet(packet, &budget, Some(&VoiceBudgetTokenizer))
                .unwrap()
                .messages
                .user;
        assert_eq!(tight_prompt, prompt);
        svc.save_voice_anchor(SaveVoiceAnchorInput {
            archived: Some(true),
            ..edit_sample(&project, &main, &lower.id)
        })
        .await
        .unwrap();

        svc.save_voice_anchor(SaveVoiceAnchorInput {
            archived: Some(true),
            ..edit_sample(&project, &child, &original.id)
        })
        .await
        .unwrap();
        let context = svc
            .get_scene_context_envelope(context_request)
            .await
            .unwrap();
        assert!(context.voice_samples.is_empty());
        let archived = Box::pin(svc.prepare_scene(request)).await.unwrap();
        assert!(archived.voice_samples.is_empty());
        assert!(
            archived
                .drafting_packet_v1
                .unwrap()
                .voice
                .exemplars
                .is_empty()
        );
        assert_eq!(
            archived.coverage.estimated_tokens,
            before.coverage.estimated_tokens
        );
    }

    #[tokio::test]
    async fn voice_budget_prepared_cost_accounts_for_native_multiline_prompt() {
        use crate::drafting::DraftTokenizer;
        use spindle_core::models::PrepareSceneInput;
        let (_dir, svc, project, character) = setup_service().await;
        let context = voice_budget_input(&svc, &project, &character).await;
        let branch = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        let request = PrepareSceneInput {
            project_id: project.clone(),
            branch_id: Some(branch.clone()),
            book_number: Some(1),
            chapter_number: Some(1),
            scene_order: Some(1),
            location_id: Some(context.location_id),
            character_ids: vec![character],
            budget_tokens: Some(16_000),
            ..Default::default()
        };
        let before = Box::pin(svc.prepare_scene(request.clone())).await.unwrap();
        let budget = crate::drafting::PacketBudget::scene_default("fixture".into(), 32_000);
        let baseline = crate::drafting::assemble_packet(
            before.drafting_packet_v1.unwrap(),
            &budget,
            Some(&VoiceBudgetTokenizer),
        )
        .unwrap()
        .messages;
        let no_packet_budget = before.coverage.estimated_tokens - 1;
        let no_packet_before = Box::pin(svc.prepare_scene(PrepareSceneInput {
            budget_tokens: Some(no_packet_budget),
            ..request.clone()
        }))
        .await
        .unwrap();
        assert!(no_packet_before.drafting_packet_v1.is_none());
        let excerpt = format!("The gate opens.\n{}", "夜明け。\n".repeat(100));
        svc.save_voice_anchor(sample(&project, &branch, &excerpt))
            .await
            .unwrap();
        let generous = Box::pin(svc.prepare_scene(request.clone())).await.unwrap();
        assert_eq!(generous.voice_samples.len(), 1);
        let tight_limit = generous.coverage.estimated_tokens;
        let tight = Box::pin(svc.prepare_scene(PrepareSceneInput {
            budget_tokens: Some(tight_limit),
            ..request.clone()
        }))
        .await
        .unwrap();
        assert_eq!(tight.voice_samples.len(), 1);
        assert_eq!(tight.coverage.voice_samples_omitted, None);
        assert_eq!(tight.coverage.estimated_tokens, tight_limit);
        let actual = crate::drafting::assemble_packet(
            tight.drafting_packet_v1.unwrap(),
            &budget,
            Some(&VoiceBudgetTokenizer),
        )
        .unwrap()
        .messages;
        assert_eq!(actual.user.matches("> 夜明け。").count(), 100);
        let accounted = tight.coverage.estimated_tokens - before.coverage.estimated_tokens;
        let actual_delta = VoiceBudgetTokenizer.count_messages(&actual).unwrap()
            - VoiceBudgetTokenizer.count_messages(&baseline).unwrap();
        assert!(
            accounted >= actual_delta,
            "prepared budget charges {accounted} tokens for a {actual_delta}-token native voice block and reports no omissions"
        );
        let native_chars = actual.user.chars().count() - baseline.user.chars().count();
        assert_eq!(accounted, native_chars.div_ceil(4));
        assert_eq!(
            tight_limit,
            before.coverage.estimated_tokens + native_chars.div_ceil(4)
        );

        let old_cutoff = before.coverage.estimated_tokens + 173;
        for limit in [old_cutoff, tight_limit - 1] {
            let omitted = Box::pin(svc.prepare_scene(PrepareSceneInput {
                budget_tokens: Some(limit),
                ..request.clone()
            }))
            .await
            .unwrap();
            assert!(omitted.voice_samples.is_empty());
            assert_eq!(omitted.coverage.voice_samples_omitted, Some(1));
            assert_eq!(
                omitted.coverage.estimated_tokens,
                before.coverage.estimated_tokens
            );
            assert!(
                omitted
                    .drafting_packet_v1
                    .unwrap()
                    .voice
                    .exemplars
                    .is_empty()
            );
        }

        let public = Box::pin(svc.prepare_scene(PrepareSceneInput {
            budget_tokens: Some(no_packet_budget),
            ..request
        }))
        .await
        .unwrap();
        assert!(public.drafting_packet_v1.is_none());
        assert_eq!(public.voice_samples.len(), 1);
        assert_eq!(public.voice_samples[0].excerpt, excerpt.trim());
        assert_eq!(public.coverage.voice_samples_omitted, None);
        assert_eq!(
            public.coverage.estimated_tokens - no_packet_before.coverage.estimated_tokens,
            173
        );
    }
}
