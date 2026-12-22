//! While the server says why it holds the queue's next start, the project's queue page and the
//! all-projects one show that reason.

use crate::web_deps::{self, last, project_card, project_list, texts, with_token};

use serde_json::{json, Value};

const WHY: &str = "Held: a reason from the server.";
const HELD: &str = "[data-queue-held]";

#[test]
fn the_reason_the_next_start_is_held_shows_on_both_queue_pages() {
    let queue = json!({"status": 200, "json": {"queue": {"entries": [{"feature": "COM-01", "state": "next", "run": null, "reason": null}], "count": 1, "paused": null, "held": WHY}, "remote_actions": true}});
    let projects = project_list(vec![project_card("alpha", 1)]);
    for (url, responses) in [
        (
            "/projects/alpha/queue",
            vec![queue.clone(), projects.clone()],
        ),
        ("/queue", vec![projects.clone(), queue.clone()]),
    ] {
        let scenario = json!({
            "url": url,
            "responses": responses,
            "steps": with_token(Vec::<Value>::new()),
            "selectors": [HELD],
        });
        let Some(out) = web_deps::run(scenario) else {
            return;
        };
        let frame: &Value = last(&out);
        assert_eq!(frame["settled"]["matches"][HELD], 1, "{url}: {out}");
        assert!(texts(frame).iter().any(|t| t == WHY), "{url}: {out}");
    }
}
