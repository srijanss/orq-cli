//! Project settings an older orq saved with design roles in orq.db's design_* columns still load: the roles are
//! ignored when read, and a save leaves the stored columns as they were.

use std::path::{Path, PathBuf};

use orq_core::project_settings::{ProjectAgent, ProjectSettings, SaveOutcome};
use orq_core::store::Store;

fn scratch(tag: &str) -> PathBuf {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-old-design-roles-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("orq.db")
}

fn stored_design_reviewer(db: &Path) -> Option<String> {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT design_reviewer_model FROM project_settings",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn settings_saved_with_design_roles_load_and_a_save_leaves_the_stored_roles_alone() {
    let db = scratch("load");
    let root = Path::new("/work/alpha");
    let chosen = ProjectSettings {
        implementer: Some(ProjectAgent {
            harness: "claude".to_string(),
            model: "sonnet".to_string(),
            effort: Some("low".to_string()),
        }),
        ..ProjectSettings::default()
    };
    let mut store = Store::open(&db).unwrap();
    assert_eq!(
        store.save_project_settings(root, 0, &chosen).unwrap(),
        SaveOutcome::Saved { revision: 1 }
    );
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "UPDATE project_settings SET design_reviewer_harness = 'pi', \
             design_reviewer_model = 'openai/gpt-6.1-terra', design_reviewer_effort = 'medium';",
        )
        .unwrap();

    assert_eq!(store.project_settings(root).unwrap().settings, chosen);
    assert_eq!(
        Store::read_project_settings(&db, root).unwrap().settings,
        chosen,
        "the read-only lookup loads them too"
    );

    let changed = ProjectSettings {
        delivery_review: false,
        ..chosen
    };
    assert_eq!(
        store.save_project_settings(root, 1, &changed).unwrap(),
        SaveOutcome::Saved { revision: 2 }
    );
    assert_eq!(store.project_settings(root).unwrap().settings, changed);
    assert_eq!(
        stored_design_reviewer(&db).as_deref(),
        Some("openai/gpt-6.1-terra"),
        "no data is deleted"
    );
}
