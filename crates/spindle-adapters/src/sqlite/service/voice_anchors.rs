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
        let branch_id = self
            .resolve_voice_anchor_branch(&input.project_id, input.branch_id.as_deref())
            .await?;
        let now = chrono::Utc::now();

        if let Some(anchor_id) = input
            .anchor_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let existing = self
                .repository
                .get_voice_anchor(&input.project_id, anchor_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("voice anchor not found: {anchor_id}"))?;
            let owned_by_target_branch = existing.branch_id == branch_id;
            if !owned_by_target_branch {
                let inherits = self
                    .repository
                    .branch_inherits_from(&input.project_id, &branch_id, &existing.branch_id)
                    .await?;
                if !inherits {
                    anyhow::bail!(
                        "voice anchor {anchor_id} belongs to branch {}, which is not an ancestor of {branch_id}",
                        existing.branch_id
                    );
                }
            }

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
            let content_rating = input.content_rating.unwrap_or(existing.content_rating);
            let excerpt = match input.excerpt.as_deref() {
                Some(raw) => normalize_trimmed_bounded(raw, "excerpt", MAX_EXCERPT_CHARS)?,
                None => existing.excerpt.clone(),
            };
            let note = match input.note.as_deref() {
                Some(raw) => normalize_optional_note(Some(raw))?,
                None => existing.note.clone(),
            };
            let source_sha256 = anchor_sha256_hex(&excerpt);
            let pinned = input.pinned.unwrap_or(existing.pinned);
            let archived = input.archived.unwrap_or(existing.archived);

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
                let anchor = self.repository.update_voice_anchor(&updated).await?;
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
            let anchor = self.repository.insert_voice_anchor(&cloned).await?;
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
            if anchor.content_rating == ContentRating::Explicit && !target_is_explicit {
                continue;
            }
            if content_rating_rank(&anchor.content_rating) > max_allowed_rank {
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
}
