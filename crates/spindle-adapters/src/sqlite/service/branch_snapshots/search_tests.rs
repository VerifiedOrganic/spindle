use super::*;
use spindle_core::models::{ContextFormat, SearchBibleField, SearchBibleInput, SearchBibleMode};

#[tokio::test]
async fn bible_search_honors_table_field_and_markdown() {
    let (_tmp, svc) = fresh_service_local().await;
    let (pid, _, _) = audit_project_and_scene(&svc, "The ship called Nightfall docked.").await;
    let search = SearchBibleInput {
        project_id: pid,
        query: "Nightfall".into(),
        limit: Some(1),
        mode: Some(SearchBibleMode::Exact),
        field: Some(SearchBibleField::Content),
        subject_table: Some("scene".into()),
        format: Some(ContextFormat::Markdown),
        budget_tokens: Some(500),
    };
    let hit = svc.search_bible(search.clone()).await.unwrap();
    assert_eq!(hit.results.len(), 1);
    assert_eq!(hit.results[0].entity_type, "scene");
    let excluded = svc
        .search_bible(SearchBibleInput {
            subject_table: Some("character".into()),
            ..search.clone()
        })
        .await
        .unwrap();
    let name = svc
        .search_bible(SearchBibleInput {
            field: Some(SearchBibleField::Name),
            ..search
        })
        .await
        .unwrap();
    assert_eq!(
        (
            excluded.results.len(),
            name.results.len(),
            hit.markdown.is_some()
        ),
        (0, 0, true),
        "Table and field restrictions must exclude the scene and Markdown must be rendered"
    );
}

fn search(
    project: &str,
    query: &str,
    mode: SearchBibleMode,
    table: Option<&str>,
    field: Option<SearchBibleField>,
) -> SearchBibleInput {
    SearchBibleInput {
        project_id: project.into(),
        query: query.into(),
        mode: Some(mode),
        field,
        subject_table: table.map(str::to_owned),
        format: None,
        limit: Some(1),
        budget_tokens: None,
    }
}

async fn named_character(
    svc: &SqliteSpindleService,
    project: &str,
    name: &str,
    summary: &str,
    aliases: &[&str],
) -> String {
    svc.create_character(spindle_core::models::CreateCharacterInput {
        project_id: project.into(),
        name: name.into(),
        summary: summary.into(),
        role: "sailor".into(),
        realm: None,
        aliases: aliases.iter().map(|v| v.to_string()).collect(),
        voice_profile: Default::default(),
        emotional_profile: Default::default(),
        initial_state: None,
    })
    .await
    .unwrap()
    .character_id
}

#[tokio::test]
async fn bible_lexical_restricts_columns_before_limiting_and_keeps_aliases() {
    use SearchBibleField::*;
    use SearchBibleMode::*;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "Lantern Lantern Lantern.").await;
    let content = named_character(
        &svc,
        &project,
        "Iris",
        "Lantern Lantern Lantern Lantern Lantern.",
        &[],
    )
    .await;
    let named = named_character(
        &svc,
        &project,
        "Éloïse Lantern",
        "Quietly takes the long route home by the empty beach.",
        &["Westwind"],
    )
    .await;
    let by = |query, mode, field| search(&project, query, mode, Some("character"), field);
    for mode in [Exact, Fuzzy] {
        let unfiltered = svc.search_bible(by("Lantern", mode, None)).await.unwrap();
        assert_eq!(
            unfiltered.results[0].entity_id, content,
            "ensure excluded character ranks first"
        );
        for (q, field, id) in [
            ("Lantern", Name, &named),
            ("Lantern", Content, &content),
            ("Westwind", Name, &named),
        ] {
            let out = svc.search_bible(by(q, mode, Some(field))).await.unwrap();
            assert_eq!(out.results.len(), 1, "{mode:?} {field:?} {out:?}");
            assert_eq!(out.results[0].entity_id, *id, "{mode:?} {field:?} {q}");
            assert_eq!(out.results[0].entity_type, "character");
            assert!(out.results[0].excerpt.contains("<mark>"));
            assert!(out.markdown.is_none());
        }
        assert!(
            svc.search_bible(by("Westwind", mode, Some(Content)))
                .await
                .unwrap()
                .results
                .is_empty()
        );
    }
    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: project.clone(),
            name: "Éloïse Harbor".into(),
            kind: "port".into(),
            summary: "Clear water".into(),
            realm: None,
            initial_state: Default::default(),
        })
        .await
        .unwrap()
        .location_id;
    let input = search(&project, "Éloïse", Exact, Some("location"), Some(Name));
    let res = svc.search_bible(input.clone()).await.unwrap();
    assert_eq!(res.results[0].entity_id, location);
    assert_eq!(res.results[0].title, "Éloïse Harbor");
    let other = svc
        .repository()
        .create_branch(&project, &branch, "sibling", "what_if", None)
        .await
        .unwrap();
    svc.repository()
        .switch_active_branch(&project, &other.id)
        .await
        .unwrap();
    assert!(svc.search_bible(input).await.unwrap().results.is_empty());
}

#[tokio::test]
async fn bible_lexical_limits_eligible_tables_even_when_a_scene_ranks_higher() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, _, scene) =
        audit_project_and_scene(&svc, "Beacon Beacon Beacon Beacon Beacon.").await;
    let wanted = named_character(&svc, &project, "Beacon", "A sailor.", &[]).await;
    for mode in [SearchBibleMode::Exact, SearchBibleMode::Fuzzy] {
        let mut query = search(&project, "Beacon", mode, None, None);
        let top = svc.search_bible(query.clone()).await.unwrap();
        assert_eq!(top.results.len(), 1);
        assert_eq!(top.results[0].entity_id, scene, "{top:?}");
        query.subject_table = Some("character".into());
        let hit = svc.search_bible(query).await.unwrap();
        assert_eq!(hit.results.len(), 1);
        assert_eq!(hit.results[0].entity_id, wanted);
        assert!(hit.results[0].score < top.results[0].score);
    }
}

#[tokio::test]
async fn bible_semantic_prefilters_active_branch_and_subject_before_top_one() {
    use crate::ai::SearchDocument;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "Waves on the pier.").await;
    let repo = svc.repository();
    let other = repo
        .create_branch(&project, &branch, "sibling", "what_if", None)
        .await
        .unwrap();
    let query = "harbor lantern";
    for (owner, table, id, content) in [
        (&branch, "scene", "scene:closer", query),
        (
            &branch,
            "character",
            "character:further",
            "lantern wind tall moon",
        ),
        (&other.id, "character", "character:sibling", query),
    ] {
        repo.upsert_search_embedding_document(
            &project,
            owner,
            id,
            &SearchDocument {
                entity_table: table.into(),
                title: id.into(),
                excerpt: content.into(),
                content: content.into(),
            },
        )
        .await
        .unwrap();
    }
    let input = search(&project, query, SearchBibleMode::Semantic, None, None);
    assert_eq!(
        svc.search_bible(input.clone()).await.unwrap().results[0].entity_id,
        "scene:closer"
    );
    let scoped = SearchBibleInput {
        subject_table: Some("character".into()),
        ..input
    };
    let out = svc.search_bible(scoped.clone()).await.unwrap();
    assert_eq!(out.results.len(), 1);
    assert_eq!(out.results[0].entity_id, "character:further");
    assert_eq!(out.results[0].entity_type, "character");
    repo.switch_active_branch(&project, &other.id)
        .await
        .unwrap();
    assert_eq!(
        svc.search_bible(scoped).await.unwrap().results[0].entity_id,
        "character:sibling"
    );
}

#[tokio::test]
async fn bible_semantic_uses_the_branch_key_to_find_eligible_vectors() {
    // Capture the two statements SQLite actually runs, including bindings.
    // Correct results alone don't tell us if every other branch was scanned.
    static QUERIES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    fn capture(sql: &str) {
        if sql.contains("vec.embedding MATCH") && !sql.starts_with("EXPLAIN") {
            QUERIES.lock().unwrap().push(sql.to_owned());
        }
    }
    let (_tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "The harbor lantern.").await;
    svc.repository()
        .upsert_search_embedding_document(
            &project,
            &branch,
            "scene:harbor",
            &crate::ai::SearchDocument {
                entity_table: "scene".into(),
                title: "Harbor".into(),
                excerpt: "Harbor".into(),
                content: "Harbor".into(),
            },
        )
        .await
        .unwrap();
    let pool = svc.repository().pool().clone();
    // This private service has four round-robin readers.
    for _ in 0..4 {
        pool.read(|conn| {
            conn.trace(Some(capture));
            Ok(())
        })
        .await
        .unwrap();
    }
    for table in [None, Some("scene")] {
        let input = search(&project, "harbor", SearchBibleMode::Semantic, table, None);
        let out = svc.search_bible(input).await.unwrap();
        assert_eq!(out.results[0].entity_id, "scene:harbor");
        let queries = std::mem::take(&mut *QUERIES.lock().unwrap());
        assert_eq!(queries.len(), 1);
        let plan = pool
            .read(move |conn| {
                let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", queries[0]))?;
                stmt.query_map([], |row| row.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .await
            .unwrap();
        assert!(
            plan.iter()
                .any(|step| step.contains("SEARCH candidate") && step.contains("branch_id=?")),
            "semantic subject {table:?} lost the branch index constraint: {plan:?}"
        );
    }
}

#[tokio::test]
async fn bible_tags_are_whole_labels_distinct_from_names_and_content() {
    use SearchBibleField::*;
    use spindle_core::models::{CreateFactionInput, CreateWorldRuleInput};
    let (_tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "Thunder over the strait.").await;
    let rule = svc
        .create_world_rule(CreateWorldRuleInput {
            project_id: project.clone(),
            rule_name: "Oath".into(),
            rule_type: "magic".into(),
            description: "Sailors report before dawn.".into(),
            relevance_tags: vec!["夜の海".into(), "Blue hour".into()],
            scan_pattern: None,
            established_in: None,
        })
        .await
        .unwrap()
        .world_rule_id;
    let faction = svc
        .create_faction(CreateFactionInput {
            project_id: project.clone(),
            name: "Oathkeepers".into(),
            faction_type: "guild".into(),
            realm: None,
            summary: "Patrol the water.".into(),
            tags: vec!["夜の海".into(), "夜の海".into()],
        })
        .await
        .unwrap()
        .faction_id;
    for mode in [SearchBibleMode::Exact, SearchBibleMode::Fuzzy] {
        let ask = async |table, field, q| {
            svc.search_bible(SearchBibleInput {
                limit: Some(10),
                ..search(&project, q, mode, table, Some(field))
            })
            .await
            .unwrap()
            .results
        };
        assert_eq!(
            ask(Some("world_rule"), Name, "Oath").await[0].entity_id,
            rule
        );
        assert!(ask(Some("world_rule"), Content, "Oath").await.is_empty());
        assert_eq!(
            ask(Some("world_rule"), Tags, "Blue hour").await[0].entity_id,
            rule
        );
        assert!(ask(Some("world_rule"), Tags, "Blue").await.is_empty());
        assert!(ask(Some("world_rule"), Tags, "Sailors").await.is_empty());
        let both = ask(None, Tags, "夜の海").await;
        assert_eq!(both.len(), 2);
        assert!(both.iter().any(|r| r.entity_id == rule));
        assert_eq!(
            ask(Some("faction"), Tags, "夜の海").await[0].entity_id,
            faction
        );
    }
    let other = svc
        .repository()
        .create_branch(&project, &branch, "sibling", "what_if", None)
        .await
        .unwrap();
    svc.repository()
        .switch_active_branch(&project, &other.id)
        .await
        .unwrap();
    let query = search(&project, "夜の海", SearchBibleMode::Exact, None, Some(Tags));
    assert!(svc.search_bible(query).await.unwrap().results.is_empty());
}

#[tokio::test]
async fn bible_rejects_unavailable_indexes_instead_of_ignoring_scope() {
    use SearchBibleField::*;
    use SearchBibleMode::*;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, _, _) = audit_project_and_scene(&svc, "The ship docked.").await;
    for (mode, table, field, reason) in [
        (Semantic, None, Some(Name), "field"),
        (Semantic, None, Some(Content), "field"),
        (Semantic, None, Some(Tags), "field"),
        (Exact, Some("faction"), Some(Name), "subject_table"),
        (Exact, Some("mystery"), None, "subject_table"),
        (Fuzzy, Some("character"), Some(Tags), "tags"),
        (Semantic, Some("unknown"), None, "subject_table"),
        (Semantic, Some("chapter"), None, "subject_table"),
    ] {
        let result = svc
            .search_bible(search(&project, "ship", mode, table, field))
            .await;
        let err = result.unwrap_err().to_string();
        assert!(err.contains(reason), "{mode:?} {table:?} {field:?}: {err}");
    }
}

#[tokio::test]
async fn bible_search_budgets_trim_only_returned_matches_and_keep_unicode() {
    use SearchBibleField::*;
    use SearchBibleMode::*;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, _, _) = audit_project_and_scene(&svc, "Lantern at night.").await;
    for n in 1..=5 {
        named_character(
            &svc,
            &project,
            &format!("灯台 {n}"),
            &"Lantern 夜の海 🌊 ".repeat(16),
            &[],
        )
        .await;
    }
    let input = SearchBibleInput {
        limit: Some(5),
        ..search(&project, "Lantern", Exact, Some("character"), Some(Content))
    };
    for format in [ContextFormat::Json, ContextFormat::Markdown] {
        let query = SearchBibleInput {
            format: Some(format),
            ..input.clone()
        };
        let all = svc.search_bible(query.clone()).await.unwrap();
        assert_eq!(all.results.len(), 5);
        let one = svc
            .search_bible(SearchBibleInput {
                limit: Some(1),
                ..query.clone()
            })
            .await
            .unwrap();
        let budget = serde_json::to_string(&one)
            .unwrap()
            .chars()
            .count()
            .div_ceil(4);
        let limited = svc
            .search_bible(SearchBibleInput {
                budget_tokens: Some(budget),
                ..query.clone()
            })
            .await
            .unwrap();
        assert_eq!(limited.results.len(), 1);
        assert_eq!(limited.results[0].entity_id, all.results[0].entity_id);
        assert!(serde_json::to_string(&limited).unwrap().chars().count() <= budget * 4);
        assert!(limited.results[0].excerpt.contains('夜'));
        if format == ContextFormat::Markdown {
            let md = limited.markdown.unwrap();
            assert!(
                md.contains("灯台") && md.contains('夜') && md.contains("Lantern"),
                "{md}"
            );
            assert!(!md.contains(&all.results[1].title));
        } else {
            assert!(limited.markdown.is_none());
        }
        let tiny = svc
            .search_bible(SearchBibleInput {
                budget_tokens: Some(0),
                ..query
            })
            .await
            .unwrap();
        assert!(tiny.results.is_empty());
        assert_eq!(
            tiny.markdown.as_deref(),
            (format == ContextFormat::Markdown).then_some("")
        );
    }
    assert_eq!(svc.search_bible(input).await.unwrap().results.len(), 5);
}

#[tokio::test]
async fn bible_tag_only_match_on_an_unindexed_subject_and_zero_limit() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, _, _) = audit_project_and_scene(&svc, "Seagulls above the pier.").await;
    let faith = svc
        .create_religion(spindle_core::models::CreateReligionInput {
            project_id: project.clone(),
            name: "The Keeper".into(),
            deity_or_principle: "The Keeper".into(),
            summary: "The crews pray together.".into(),
            tags: vec!["Lantern".into()],
        })
        .await
        .unwrap();
    let query = search(
        &project,
        "Lantern",
        SearchBibleMode::Exact,
        Some("religion"),
        Some(SearchBibleField::Tags),
    );
    let tags = svc.search_bible(query.clone()).await.unwrap();
    assert_eq!(tags.results.len(), 1);
    assert_eq!(tags.results[0].entity_id, faith.religion_id);
    assert_eq!(tags.results[0].title, "The Keeper");
    for mode in [
        SearchBibleMode::Exact,
        SearchBibleMode::Fuzzy,
        SearchBibleMode::Semantic,
    ] {
        let field = (mode != SearchBibleMode::Semantic).then_some(SearchBibleField::Tags);
        let zero = svc
            .search_bible(SearchBibleInput {
                mode: Some(mode),
                field,
                limit: Some(0),
                ..query.clone()
            })
            .await
            .unwrap();
        assert!(zero.results.is_empty());
    }
}
