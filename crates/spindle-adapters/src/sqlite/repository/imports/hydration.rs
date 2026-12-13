use super::*;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct HydrationIntent {
    pub(crate) session_id: String,
    pub(crate) project_id: String,
    pub(crate) branch_id: String,
    pub(crate) structure_digest: String,
    pub(crate) decision_revision: String,
    pub(crate) include_scenes: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct HydrationPlacement {
    pub(crate) chapters: BTreeMap<String, HydratedChapter>,
    pub(crate) scene_digest: Option<String>,
    pub(crate) source_dependencies: BTreeMap<String, String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct HydratedChapter {
    pub(crate) id: String,
    pub(crate) book_number: i32,
    pub(crate) chapter_number: i32,
}

struct HydrationCompletion {
    structure_digest: Option<String>,
    decision_revision: Option<String>,
    completed_scenes: Option<bool>,
    placement: Option<String>,
    report: String,
}

pub(crate) fn legacy_report_covers(
    report: &ImportHydrationReport,
    include_scenes: bool,
) -> Result<()> {
    let scenes_completed = !report
        .skipped_sections
        .iter()
        .any(|section| section == "scenes")
        && report.record_counts.iter().any(|count| {
            count.entity_type == "scene"
                && (count.created != 0 || count.updated != 0 || count.skipped == 0)
        });
    anyhow::ensure!(
        !include_scenes || scenes_completed,
        "the legacy hydration receipt cannot establish scene coverage; start a new import or choose another destination"
    );
    Ok(())
}

impl Repository {
    async fn hydration_completion(
        &self,
        session_id: &str,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Option<HydrationCompletion>> {
        let (session_id, project_id, branch_id) = (
            session_id.to_owned(),
            project_id.to_owned(),
            branch_id.to_owned(),
        );
        self.pool()
            .read(move |conn| {
                conn.query_row(
                    "SELECT structure_digest, decision_revision, completed_scenes, placement, report
                     FROM import_hydration_intent
                     WHERE session_id = ?1 AND project_id = ?2 AND branch_id = ?3",
                    rusqlite::params![session_id, project_id, branch_id],
                    |row| {
                        Ok(HydrationCompletion {
                            structure_digest: row.get(0)?,
                            decision_revision: row.get(1)?,
                            completed_scenes: row.get(2)?,
                            placement: row.get(3)?,
                            report: row.get(4)?,
                        })
                    },
                )
                .optional_inner()
            })
            .await
    }

    pub(crate) async fn lookup_hydration(
        &self,
        intent: &HydrationIntent,
    ) -> Result<Option<ImportHydrationReport>> {
        let Some(stored) = self
            .hydration_completion(&intent.session_id, &intent.project_id, &intent.branch_id)
            .await?
        else {
            // A snapshot restored after migration may carry only the public report.
            let report = self
                .get_import_session(&intent.session_id)
                .await?
                .hydration_report;
            return visible_receipt(report.as_ref())
                .map(|value| serde_json::from_value::<ImportHydrationReport>(value.clone()))
                .transpose()?
                .filter(|report| {
                    report.session_id == intent.session_id
                        && report.project_id == intent.project_id
                        && report.branch_id == intent.branch_id
                })
                .map(|report| {
                    legacy_report_covers(&report, intent.include_scenes)?;
                    Ok(report)
                })
                .transpose();
        };
        let report = serde_json::from_str(&stored.report)?;
        let Some(completed_scenes) = stored.completed_scenes else {
            legacy_report_covers(&report, intent.include_scenes)?;
            return Ok(Some(report));
        };
        anyhow::ensure!(
            stored.decision_revision.as_deref() == Some(&intent.decision_revision),
            "applied decisions changed since hydration; start a new import or choose another destination"
        );
        anyhow::ensure!(
            stored.structure_digest.as_deref() == Some(&intent.structure_digest),
            "import source or analysis changed since hydration; start a new import or choose another destination"
        );
        Ok((!intent.include_scenes || completed_scenes).then_some(report))
    }

    /// Missing placement marks a historical receipt without recorded dependencies.
    pub(crate) async fn hydration_source_dependencies(
        &self,
        session_id: &str,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Option<BTreeMap<String, String>>> {
        self.hydration_completion(session_id, project_id, branch_id)
            .await?
            .and_then(|stored| stored.placement)
            .map(|placement| {
                Ok(serde_json::from_str::<HydrationPlacement>(&placement)?.source_dependencies)
            })
            .transpose()
    }

    /// Read placement for a compatible request after lookup found incomplete coverage.
    pub(crate) async fn incomplete_scene_hydration(
        &self,
        intent: &HydrationIntent,
    ) -> Result<Option<(HydrationPlacement, ImportHydrationReport)>> {
        self.hydration_completion(&intent.session_id, &intent.project_id, &intent.branch_id)
            .await?
            .map(|stored| {
                anyhow::ensure!(
                    intent.include_scenes && stored.completed_scenes == Some(false),
                    "scene hydration requires an incomplete receipt"
                );
                Ok((
                    serde_json::from_str(
                        stored
                            .placement
                            .as_deref()
                            .context("missing hydration placement")?,
                    )?,
                    serde_json::from_str(&stored.report)?,
                ))
            })
            .transpose()
    }

    pub(super) async fn remember_hydration_in_tx(
        &self,
        intent: &HydrationIntent,
        placement: &HydrationPlacement,
        report: &ImportHydrationReport,
    ) -> Result<()> {
        let intent = intent.clone();
        let placement = serde_json::to_string(placement)?;
        let completed_scenes = !report
            .skipped_sections
            .iter()
            .any(|section| section == "scenes");
        let report = serde_json::to_string(report)?;
        self.pool()
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO import_hydration_intent (
                        session_id, project_id, branch_id, structure_digest, decision_revision,
                        requested_scenes, completed_scenes, placement, report
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT (session_id, project_id, branch_id) DO UPDATE SET
                        requested_scenes = excluded.requested_scenes,
                        completed_scenes = excluded.completed_scenes,
                        placement = excluded.placement,
                        report = excluded.report",
                    rusqlite::params![
                        intent.session_id,
                        intent.project_id,
                        intent.branch_id,
                        intent.structure_digest,
                        intent.decision_revision,
                        intent.include_scenes,
                        completed_scenes,
                        placement,
                        report,
                    ],
                )
            })
            .await?;
        Ok(())
    }

    pub(super) async fn preserve_legacy_hydration_in_tx(
        &self,
        session_id: &str,
        report: &Value,
    ) -> Result<()> {
        let session_id = session_id.to_owned();
        let report = serde_json::to_string(report)?;
        self.pool()
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO import_hydration_intent (session_id, project_id, branch_id, report)
                     SELECT ?1, branch.project_id, branch.id, ?2
                     FROM bible_branch branch
                     WHERE branch.id = COALESCE(?2 ->> '$.branch_id', ?2 ->> '$.target_branch_id')
                       AND branch.project_id = (?2 ->> '$.project_id')
                       AND ?1 = (?2 ->> '$.session_id')
                     ON CONFLICT (session_id, project_id, branch_id) DO NOTHING",
                    rusqlite::params![session_id, report],
                )
            })
            .await?;
        Ok(())
    }
}
