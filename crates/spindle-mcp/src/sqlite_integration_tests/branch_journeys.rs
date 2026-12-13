//! Follow a scene through competing branches, selection and an operator correction.
use super::*;
use spindle_adapters::sqlite::records::CanonicalFact;
use spindle_core::models::{
    CommitSceneInput, CreateTimelineEventInput, KnowledgeLearnedEntry, ListSceneVersionsInput,
    MergeBranchInput, RestoreSceneVersionInput, SelectAlternativeInput,
};

const ORIGINAL: &str = "Mara waited outside the closed harbor.";
const ALTERNATE: &str = "Mara went south to the headland.";
const HEADLAND: &str = "Mara lit the headland beacon.";
const FIRST: &str = "Mara climbed the dark stair.";
const SELECTED: &str = "Mara climbed the stair. The first bell meant high tide.";
const CORRECTED: &str =
    "Mara climbed the stair. The first bell meant high tide. The harbor was open.";
const TIDE: &str = "The first bell means high tide.";
const HARBOR: &str = "The harbor is open.";
const MOTTO: &str = "Wait for the bell.";

fn draft(project: &str, prose: &str) -> SaveSceneDraftInput {
    SaveSceneDraftInput {
        project_id: project.into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: prose.into(),
        summary: prose.into(),
        content_rating: ContentRating::General,
        ..Default::default()
    }
}

async fn branch(svc: &SqliteSpindleService, project: &str, main: &str, name: &str) -> String {
    let branch = svc
        .create_branch(CreateBranchInput {
            project_id: project.into(),
            name: name.into(),
            branch_type: "feature".into(),
            description: None,
            parent_branch_id: Some(main.into()),
        })
        .await
        .unwrap()
        .branch_id;
    svc.switch_branch(SwitchBranchInput {
        project_id: project.into(),
        branch_id: branch.clone(),
    })
    .await
    .unwrap();
    branch
}

async fn bell(svc: &SqliteSpindleService, project: &str, summary: &str) -> String {
    svc.create_timeline_event(CreateTimelineEventInput {
        project_id: project.into(),
        title: "The bell".into(),
        event_type: "milestone".into(),
        placement: StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            note: None,
        },
        summary: summary.into(),
        related_entity_ids: Vec::new(),
    })
    .await
    .unwrap()
    .timeline_event_id
}

struct Alternatives {
    project: String,
    main: String,
    target: String,
    other: String,
    other_scene: String,
    free_scene: String,
    chosen: String,
    source: String,
    source_version: String,
    character: String,
    dawn: String,
    dusk: String,
    knowledge: String,
    motto: CanonicalFact,
}

async fn alternatives(svc: &SqliteSpindleService) -> Alternatives {
    let project = svc
        .create_project(CreateProjectInput {
            name: "Harbor".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Reopen the harbor.".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let main = project.branch_id;
    let project = project.project_id;
    let character = svc
        .create_character(CreateCharacterInput {
            project_id: project.clone(),
            name: "Mara".into(),
            summary: "The gatekeeper.".into(),
            role: "protagonist".into(),
            realm: None,
            aliases: vec![],
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
        })
        .await
        .unwrap()
        .character_id;
    let seed: CommitSceneInput = serde_json::from_value(serde_json::json!({
        "project_id": project, "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "expected_scene_version": 0, "full_text": ORIGINAL, "summary": ORIGINAL,
        "content_rating": "general", "idempotency_key": "seed-harbor",
        "continuity": {"canonical_facts":[{"key":"harbor_motto", "value":MOTTO}]}
    }))
    .unwrap();
    let saved = Box::pin(svc.commit_scene(seed)).await.unwrap();
    assert_eq!(saved.version_number, 1);
    assert_eq!(saved.applied.canonical_fact_ids.len(), 1);
    let target = saved.scene_id;
    let motto = svc
        .repository()
        .get_canonical_fact(&saved.applied.canonical_fact_ids[0])
        .await
        .unwrap();
    assert_eq!(motto.project_id, project);
    assert_eq!(motto.branch_id, main);
    assert_eq!(motto.scene_id.as_deref(), Some(target.as_str()));
    assert_eq!(motto.predicate, "harbor_motto");
    assert_eq!(motto.value_text.as_deref(), Some(MOTTO));
    let dawn = bell(svc, &project, "Dawn").await;
    let other = branch(svc, &project, &main, "Headland").await;
    let other_scene = svc
        .save_scene_draft(draft(&project, ALTERNATE))
        .await
        .unwrap()
        .scene_id;
    let mut free = draft(&project, HEADLAND);
    free.scene_order = 2;
    let free_scene = svc.save_scene_draft(free).await.unwrap().scene_id;
    let chosen = branch(svc, &project, &main, "Belfry").await;
    let source = svc
        .save_scene_draft(draft(&project, FIRST))
        .await
        .unwrap()
        .scene_id;
    assert_ne!(source, target);
    let dusk = bell(svc, &project, "Dusk").await;
    let mut next = draft(&project, SELECTED);
    next.knowledge_learned.push(KnowledgeLearnedEntry {
        character_id: character.clone(),
        fact: TIDE.into(),
        source_summary: None,
        secret_of_fact_id: None,
        reader_visible: None,
    });
    // A bad second acquisition must not leave the first, the prose, or a version.
    let mut invalid = next.clone();
    invalid.knowledge_learned.push(KnowledgeLearnedEntry {
        character_id: "character:missing".into(),
        fact: HARBOR.into(),
        source_summary: None,
        secret_of_fact_id: None,
        reader_visible: None,
    });
    let error = svc.save_scene_draft(invalid).await.unwrap_err();
    assert!(format!("{error:#}").contains("character"), "{error:#}");
    let repo = svc.repository();
    assert_eq!(repo.get_scene(&source).await.unwrap().full_text, FIRST);
    assert!(repo.list_scene_versions(&source).await.unwrap().is_empty());
    assert!(
        repo.list_knowledge_facts_by_project(&project)
            .await
            .unwrap()
            .is_empty()
    );
    let updated = svc.save_scene_draft(next).await.unwrap();
    assert_eq!(updated.scene_id, source);
    let facts = repo
        .list_knowledge_facts_by_project(&project)
        .await
        .unwrap();
    assert_eq!(facts.len(), 1);
    let knowledge = facts[0].id.clone();
    let source_version = repo
        .list_scene_versions(&source)
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .id;
    Alternatives {
        project,
        main,
        target,
        other,
        other_scene,
        free_scene,
        chosen,
        source,
        source_version,
        character,
        dawn,
        dusk,
        knowledge,
        motto,
    }
}

impl Alternatives {
    fn selection(&self, branch: &str) -> SelectAlternativeInput {
        SelectAlternativeInput {
            project_id: self.project.clone(),
            branch_id: branch.into(),
        }
    }

    fn switch(&self, branch: &str) -> SwitchBranchInput {
        SwitchBranchInput {
            project_id: self.project.clone(),
            branch_id: branch.into(),
        }
    }

    fn direct_merge(&self) -> MergeBranchInput {
        MergeBranchInput {
            project_id: self.project.clone(),
            source_branch_id: self.other.clone(),
            target_branch_id: Some(self.main.clone()),
            merge_type: "fast_forward".into(),
        }
    }

    async fn history(
        &self,
        svc: &SqliteSpindleService,
        scene_id: &str,
        branch: &str,
        current: &str,
        prior: &[&str],
    ) -> Vec<String> {
        let repo = svc.repository();
        let scene = repo.get_scene(scene_id).await.unwrap();
        assert_eq!(scene.branch_id, branch);
        assert_eq!(scene.project_id, self.project);
        assert_eq!(scene.full_text, current);
        let versions = repo.list_scene_versions(scene_id).await.unwrap();
        assert_eq!(versions.len(), prior.len(), "{current}");
        let mut ids = vec![];
        for (i, (v, expected)) in versions.iter().rev().zip(prior).enumerate() {
            assert_eq!(v.project_id, self.project);
            assert_eq!(v.scene_id, scene_id);
            assert_eq!(v.branch_id, branch);
            assert_eq!(v.version_number as usize, i + 1);
            assert_eq!(v.full_text, *expected);
            ids.push(v.id.clone());
        }
        let listed = svc
            .list_scene_versions(ListSceneVersionsInput {
                project_id: self.project.clone(),
                scene_id: scene_id.into(),
            })
            .await
            .unwrap();
        assert_eq!(
            listed
                .versions
                .into_iter()
                .rev()
                .map(|v| v.scene_version_id)
                .collect::<Vec<_>>(),
            ids
        );
        ids
    }

    async fn check(
        &self,
        svc: &SqliteSpindleService,
        current: &str,
        prior: &[&str],
    ) -> Vec<String> {
        let repo = svc.repository();
        let promoted = !prior.is_empty();
        let active = if promoted { &self.main } else { &self.chosen };
        assert_eq!(
            repo.active_branch_id_public(&self.project).await.unwrap(),
            *active
        );
        self.history(svc, &self.other_scene, &self.other, ALTERNATE, &[])
            .await;
        self.history(svc, &self.free_scene, &self.other, HEADLAND, &[])
            .await;
        let source = self
            .history(svc, &self.source, &self.chosen, SELECTED, &[FIRST])
            .await;
        assert_eq!(source, std::slice::from_ref(&self.source_version));
        let target_ids = self
            .history(svc, &self.target, &self.main, current, prior)
            .await;
        let mut facts = repo
            .list_knowledge_facts_by_project(&self.project)
            .await
            .unwrap();
        facts.sort_by(|a, b| a.fact.cmp(&b.fact));
        assert_eq!(facts.len(), if current == CORRECTED { 2 } else { 1 });
        assert!(
            facts
                .iter()
                .all(|v| v.branch_id == *active && v.character_id == self.character)
        );
        assert_eq!(facts[0].id, self.knowledge);
        assert_eq!(facts[0].fact, TIDE);
        if current == CORRECTED {
            assert_eq!(facts[1].fact, HARBOR);
        }
        let dawn = repo.get_timeline_event(&self.dawn).await.unwrap();
        assert_eq!(dawn.branch_id, self.main);
        assert_eq!(dawn.title, "The bell");
        let dusk = repo.get_timeline_event(&self.dusk).await.unwrap();
        assert_eq!(dusk.branch_id, *active);
        assert_eq!(
            dusk.title,
            if promoted {
                "The evening bell"
            } else {
                "The bell"
            }
        );
        let motto = repo.get_canonical_fact(&self.motto.id).await.unwrap();
        assert_eq!(
            serde_json::to_value(motto).unwrap(),
            serde_json::to_value(&self.motto).unwrap(),
            "the original canonical fact changed"
        );
        target_ids
    }

    fn correction(&self) -> CommitSceneInput {
        serde_json::from_value(serde_json::json!({
            "project_id": self.project, "branch_id": self.main, "scene_id": self.target,
            "book_number": 1, "chapter_number": 1, "scene_order":1,
            "content_rating":"general","expected_scene_version": 2,
            "full_text": CORRECTED, "summary": "Mara opens the harbor.",
            "continuity": { "knowledge_learned": [{"character_id":self.character,"fact":HARBOR}] },
            "idempotency_key":"correct-harbor"
        }))
        .unwrap()
    }
}

#[tokio::test]
async fn promote_or_reject_is_one_history_transition() {
    let (tmp, svc) = fresh_service().await;
    let fx = Box::pin(alternatives(&svc)).await;
    fx.check(&svc, ORIGINAL, &[]).await;
    let error = svc
        .select_alternative(fx.selection(&fx.chosen))
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("UNIQUE constraint failed: timeline_event."),
        "{error:#}"
    );
    drop(svc);

    let svc = reopen_service(&tmp).await;
    fx.check(&svc, ORIGINAL, &[]).await;
    // Simulate resolving the name collision, the only change before the retry.
    let dusk = fx.dusk.clone();
    let owner = fx.chosen.clone();
    let changed = svc
        .repository()
        .pool()
        .write(move |db| {
            db.execute(
                "UPDATE timeline_event SET title = 'The evening bell'
                 WHERE id = ?1 AND branch_id = ?2",
                [&dusk, &owner],
            )
        })
        .await
        .unwrap();
    assert_eq!(changed, 1);
    let accepted = svc
        .select_alternative(fx.selection(&fx.chosen))
        .await
        .unwrap();
    assert_eq!(accepted.selected_branch_id, fx.chosen);
    assert_eq!(accepted.target_branch_id, fx.main);
    drop(svc);

    let svc = reopen_service(&tmp).await;
    let ids = fx.check(&svc, SELECTED, &[ORIGINAL]).await;
    svc.switch_branch(fx.switch(&fx.other)).await.unwrap();
    let other = svc
        .select_alternative(fx.selection(&fx.other))
        .await
        .unwrap_err();
    assert!(
        other.to_string().contains("unresolved scene conflict"),
        "{other:#}"
    );
    drop(svc);

    let svc = reopen_service(&tmp).await;
    let repo = svc.repository();
    let main = repo
        .list_scenes_by_project_and_branch(&fx.project, &fx.main)
        .await
        .unwrap();
    assert_eq!(
        main.iter()
            .map(|scene| scene.id.as_str())
            .collect::<Vec<_>>(),
        [fx.target.as_str()],
        "strict rejection copied the unoccupied Headland slot into main"
    );
    assert_eq!(
        repo.active_branch_id_public(&fx.project).await.unwrap(),
        fx.other
    );
    assert_eq!(
        fx.history(&svc, &fx.target, &fx.main, SELECTED, &[ORIGINAL])
            .await,
        ids
    );

    // The same source and destination can still be merged explicitly with partial results.
    let partial = svc.merge_branch(fx.direct_merge()).await.unwrap();
    assert_eq!(partial.source_branch_id, fx.other);
    assert_eq!(partial.target_branch_id, fx.main);
    assert!(partial.has_conflicts);
    assert_eq!(partial.conflicts.len(), 1);
    let conflict = &partial.conflicts[0];
    assert_eq!(
        (
            conflict.book_number,
            conflict.chapter_number,
            conflict.scene_order
        ),
        (1, 1, 1)
    );
    assert_eq!(conflict.source_scene_id, fx.other_scene);
    assert_eq!(conflict.target_scene_id, fx.target);
    assert_eq!(partial.applied_scenes, 1);
    drop(svc);

    let svc = reopen_service(&tmp).await;
    let repo = svc.repository();
    assert_eq!(
        repo.active_branch_id_public(&fx.project).await.unwrap(),
        fx.other
    );
    let main = repo
        .list_scenes_by_project_and_branch(&fx.project, &fx.main)
        .await
        .unwrap();
    assert_eq!(main.len(), 2);
    let copied = main.iter().find(|scene| scene.scene_order == 2).unwrap();
    assert_eq!((copied.book_number, copied.chapter_number), (1, 1));
    assert_eq!(copied.full_text, HEADLAND);
    assert_ne!(copied.id, fx.free_scene);
    assert_eq!(
        fx.history(&svc, &fx.target, &fx.main, SELECTED, &[ORIGINAL])
            .await,
        ids
    );
    svc.switch_branch(fx.switch(&fx.main)).await.unwrap();
    // The source and target each have a version 1, but neither can restore the other's.
    for (scene_id, version_id) in [(&fx.source, &ids[0]), (&fx.target, &fx.source_version)] {
        let error = svc
            .restore_scene_version(RestoreSceneVersionInput {
                project_id: fx.project.clone(),
                scene_id: scene_id.clone(),
                scene_version_id: version_id.clone(),
            })
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("scene version not found"),
            "{error:#}"
        );
    }
    let mut blocked = fx.correction();
    blocked.continuity.canonical_facts = serde_json::from_value(serde_json::json!([
        {"key":"harbor_motto", "value":"Never wait."}
    ]))
    .unwrap();
    let response = Box::pin(svc.commit_scene(blocked)).await.unwrap();
    assert!(response.blocking_count > 0);
    assert!(response.issues.iter().any(
        |i| i.check_type == "canonical_fact_consistency" && i.message.contains("harbor_motto")
    ));
    assert!(
        svc.repository()
            .find_scene_commit_receipt("correct-harbor")
            .await
            .unwrap()
            .is_none()
    );
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(fx.check(&svc, SELECTED, &[ORIGINAL]).await, ids);
    let corrected = Box::pin(svc.commit_scene(fx.correction())).await.unwrap();
    assert_eq!(corrected.scene_id, fx.target);
    assert_eq!(corrected.version_number, 3);
    assert_eq!(corrected.blocking_count, 0);
    assert!(!corrected.idempotent_replay);
    drop(svc);

    let svc = reopen_service(&tmp).await;
    let versions = fx.check(&svc, CORRECTED, &[ORIGINAL, SELECTED]).await;
    assert_eq!(versions[0], ids[0]);
    let replay = Box::pin(svc.commit_scene(fx.correction())).await.unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, corrected.operation_id);
    assert_eq!(replay.version_number, 3);
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(
        fx.check(&svc, CORRECTED, &[ORIGINAL, SELECTED]).await,
        versions
    );
    let counts = svc
        .repository()
        .pool()
        .read(|db| {
            db.query_row(
                "SELECT (SELECT count(*) FROM scene), (SELECT count(*) FROM scene_commit_receipt),
                (SELECT count(*) FROM scene_version), (SELECT count(*) FROM canonical_fact),
                (SELECT count(*) FROM pragma_foreign_key_check)",
                [],
                |r| {
                    Ok((
                        r.get::<_, i32>(0)?,
                        r.get::<_, i32>(1)?,
                        r.get::<_, i32>(2)?,
                        r.get::<_, i32>(3)?,
                        r.get::<_, i32>(4)?,
                    ))
                },
            )
        })
        .await
        .unwrap();
    assert_eq!(counts, (5, 2, 3, 1, 0));
}
