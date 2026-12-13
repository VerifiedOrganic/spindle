//! Persisted authored links carried inside structured JSON instead of an FK.
use super::*;

#[derive(Clone, Copy)]
enum LinkInArray {
    Item,
    Field(&'static str),
    FieldItems(&'static str),
}

use LinkInArray::*;

// These fields name record identities. Prose and historical workflow
// artifacts are deliberately outside the inventory.
const LINK_COLUMNS: &[(&str, &str, LinkInArray)] = &[
    ("timeline_event", "related_entity_ids", Item),
    ("character_arc", "connected_theme_ids", Item),
    ("motif", "connected_theme_ids", Item),
    ("plot_line", "connected_conflict_ids", Item),
    ("plot_line", "connected_theme_ids", Item),
    ("scene_beat_annotation", "motif_ids", Item),
    ("scene_beat_annotation", "theme_ids", Item),
    ("scene_beat_annotation", "conflict_ids", Item),
    ("chapter_plan", "target_theme_ids", Item),
    ("chapter_plan", "target_conflict_ids", Item),
    ("chapter_plan", "target_plot_line_ids", Item),
    ("chapter_plan", "scenes", Field("location_id")),
    ("chapter_plan", "scenes", FieldItems("character_ids")),
    ("chapter_outline", "beats", Field("scene_id")),
];

impl LinkInArray {
    fn visit_ids(self, value: &Value, mut visit: impl FnMut(&str)) {
        let stored = value
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        let decoded = stored.as_ref().unwrap_or(value);
        for item in decoded.as_array().into_iter().flatten() {
            match self {
                Item => item.as_str().into_iter().for_each(&mut visit),
                Field(field) => item[field].as_str().into_iter().for_each(&mut visit),
                FieldItems(field) => item[field]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .for_each(&mut visit),
            }
        }
    }
}

impl RestorePlan {
    pub(super) fn check_authored_links(
        &self,
        conn: &Connection,
        branch_id: &str,
        conflicts: &mut Vec<String>,
    ) -> Result<()> {
        let deleted: BTreeMap<_, _> = self
            .tables
            .iter()
            .flat_map(|table| {
                table.deleted.iter().filter_map(|key| {
                    let id = table.live[key].get("id")?.as_str()?;
                    Some((id, table.table.name))
                })
            })
            .collect();
        if deleted.is_empty() {
            return Ok(());
        }

        let mut columns_by_child = BTreeMap::<&str, Vec<_>>::new();
        for &(table, column, kind) in LINK_COLUMNS {
            columns_by_child
                .entry(table)
                .or_default()
                .push((column, kind));
        }
        for (name, references) in columns_by_child {
            let table = self
                .table(name)
                .context("authored reference table is outside the manifest")?;
            let external = read_rows(
                conn,
                name,
                &table.columns,
                "branch_id IS NOT ?1",
                [branch_id],
            )?;
            let mut missing = BTreeSet::new();
            let mut inspect = |row: &SnapshotRow| -> Result<()> {
                let dependent = key_for(&table.columns, row)?;
                for &(column, kind) in &references {
                    if let Some(value) = row.get(column) {
                        kind.visit_ids(value, |id| {
                            if let Some(parent) = deleted.get(id) {
                                missing.insert((*parent, id.to_owned(), dependent.clone()));
                            }
                        });
                    }
                }
                Ok(())
            };
            for (key, row) in table.retained.iter().chain(&table.inserted) {
                inspect(&table.effective_row(key, row))?;
            }
            for row in &external {
                inspect(row)?;
            }
            for (parent, id, dependent) in missing {
                conflicts.push(format!(
                    "{parent} {id} is referenced by {name} {}",
                    dependent.join(", ")
                ));
            }
        }
        Ok(())
    }
}
