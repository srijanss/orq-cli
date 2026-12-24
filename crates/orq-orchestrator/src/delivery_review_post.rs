//! Posting the stored delivery review to the run's review request, with the provider CLI the request
//! was opened with: on GitLab, draft notes published together. Nothing here approves, merges or
//! changes the state of a request.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::delivery_review::{
    stored_delivery_review, DeliveryReview, DELIVERY_REVIEW_FILE, DIFF_FILE,
};
use crate::review_draft::{run_captured, DraftSession};
use crate::review_request::{provider_environment, repository_url};
use crate::store::{RunRecord, RunStore, StoreError};

/// Hidden in the body of the summary orq posts.
const SUMMARY_MARKER: &str = "<!-- orq:delivery-review:summary -->";
/// Hidden in the body of each line comment orq posts.
const FINDING_MARKER: &str = "<!-- orq:delivery-review:finding -->";
/// The largest stored diff read to place the findings.
const MAX_DIFF_BYTES: u64 = 64 * 1024 * 1024;

/// Post the delivery review of `run_id` to its review request with the provider CLI at `program`,
/// each call allowed `timeout`. The answer is why it was not posted, if it was not; it is also kept
/// with the stored review.
pub fn post_delivery_review(
    store: &RunStore,
    run_id: &str,
    program: &Path,
    timeout: Duration,
) -> Option<String> {
    let not_posted = post(store, run_id, program, timeout).err();
    // Best effort: the caller is told either way.
    let _ = note(store, run_id, not_posted.as_deref());
    not_posted
}

/// Keep why the review was not posted with the stored review, for the run page; a post that works
/// clears it.
fn note(store: &RunStore, run_id: &str, not_posted: Option<&str>) -> Result<(), StoreError> {
    let Some(mut stored) = stored_delivery_review(store, run_id)? else {
        return Ok(());
    };
    let Some(fields) = stored.as_object_mut() else {
        return Ok(());
    };
    match not_posted {
        Some(reason) => fields.insert("not_posted".to_string(), json!(reason)),
        None => fields.remove("not_posted"),
    };
    store.write_run_file(run_id, DELIVERY_REVIEW_FILE, stored.to_string().as_bytes())?;
    Ok(())
}

fn post(store: &RunStore, run_id: &str, program: &Path, timeout: Duration) -> Result<(), String> {
    let failed = |e: StoreError| format!("{e:?}");
    let record = store.load(run_id).map_err(failed)?;
    let stored = stored_delivery_review(store, run_id).map_err(failed)?;
    let request = crate::review_request::recorded_review(store, run_id).map_err(failed)?;
    let (Some(stored), Some(request)) = (stored, request) else {
        return Ok(());
    };
    let delivered = DeliveryReview { stored };
    let stored = &delivered.stored;
    if stored["status"] != "reviewed" {
        return Ok(());
    }
    let repo = repository_url(&record).map_err(failed)?;
    let head = stored["head_sha"].as_str().unwrap_or_default();
    let (host, path) = crate::ci_wait::address(&repo, head)
        .ok_or("the repository or commit cannot be addressed safely")?;
    // Only a finding has a line to place.
    let wanted: HashSet<(&str, u64)> = list(&stored["review"]["findings"])
        .iter()
        .map(|finding| {
            let line = finding["line"].as_u64().unwrap_or_default();
            (text(&finding["file"]), line)
        })
        .collect();
    let diff = match wanted.is_empty() {
        true => None,
        false => store
            .read_run_file(run_id, DIFF_FILE, MAX_DIFF_BYTES)
            .map_err(failed)?,
    }
    .unwrap_or_default();
    let api = Api {
        store,
        record: &record,
        program,
        host,
        timeout,
    };
    let mut review = stored["review"].clone();
    review["findings"] = delivered.judged_findings();
    review["worth_fixing"] = json!(delivered.worth_fixing());
    if stored["second_look"]["status"] == "missing" {
        review["second_look_missing"] = stored["second_look"]["reason"].clone();
    }
    // Both agents' words are untrusted: nothing posted may carry a secret.
    let review: Value = serde_json::from_slice(&orq_core::redact::redact_bytes(
        review.to_string().as_bytes(),
    ))
    .map_err(|_| "the review could not be redacted".to_string())?;
    let review = &review;
    let lines = diff_lines(&String::from_utf8_lossy(&diff), &wanted);
    if record.provider == "github" {
        let pull = PullRequest::new(path, &request.id)?;
        return github(&api, &pull, head, review, &lines);
    }
    let mr = format!(
        "projects/{}/merge_requests/{}",
        path.replace('/', "%2F"),
        request.id
    );
    gitlab(&api, &mr, head, review, &lines)
}

/// One provider's API, called with its CLI.
struct Api<'a> {
    store: &'a RunStore,
    record: &'a RunRecord,
    program: &'a Path,
    host: &'a str,
    timeout: Duration,
}

impl Api<'_> {
    /// The answer of `method` on `endpoint`, with `body` as the request's JSON body.
    fn call(&self, method: &str, endpoint: &str, body: Option<&Value>) -> Result<String, String> {
        let mut args: Vec<String> = ["api", "--hostname", self.host, "--method", method, endpoint]
            .map(str::to_string)
            .to_vec();
        if let Some(body) = body {
            // The session has no input, so the body goes in a file of its own.
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let file = self
                .store
                .write_run_file(
                    &self.record.run_id,
                    &format!("delivery-review-post-{next}.json"),
                    body.to_string().as_bytes(),
                )
                .map_err(|e| format!("{e:?}"))?;
            args.extend(
                [
                    "--header",
                    "Content-Type: application/json",
                    "--input",
                    &file.to_string_lossy(),
                ]
                .map(str::to_string),
            );
        }
        if method == "GET" {
            args.push("--paginate".to_string());
        }
        self.run(args, &format!("{method} {endpoint}"))
    }

    /// The answer of the GraphQL `operation` of `query`, whose other `fields` are its variables.
    fn graphql(&self, operation: &str, query: &str, fields: &[String]) -> Result<String, String> {
        let mut args: Vec<String> = ["api", "--hostname", self.host, "graphql", "-f"]
            .map(str::to_string)
            .to_vec();
        args.extend([format!("operationName={operation}"), "-f".to_string()]);
        args.push(format!("query={query}"));
        args.extend(fields.iter().cloned());
        self.run(args, operation)
    }

    /// The output of the CLI run with `args`; a failure is named `what`.
    fn run(&self, args: Vec<String>, what: &str) -> Result<String, String> {
        // Only the session's own summary is kept: the provider's words can carry credentials.
        run_captured(
            &DraftSession {
                program: self.program.to_string_lossy().into_owned(),
                args,
                env: provider_environment(),
                cwd: self.record.worktree.clone(),
            },
            self.timeout,
        )
        .map_err(|failed| format!("{what}: {}", failed.reason))
    }

    /// Every item `endpoint` lists, over all its pages.
    fn items(&self, endpoint: &str) -> Result<Vec<Value>, String> {
        let answer = self.call("GET", endpoint, None)?;
        // Paginating prints one array a page.
        let mut items = Vec::new();
        for page in serde_json::Deserializer::from_str(&answer).into_iter::<Vec<Value>>() {
            items.extend(page.map_err(|_| format!("GET {endpoint}: the answer is not a list"))?);
        }
        Ok(items)
    }
}

/// A line of the new side of the diff: its file's old name and, for an unchanged line, its old number.
struct DiffLine {
    old_path: String,
    old_line: Option<u64>,
}

/// Of the `wanted` lines, those a comment can be placed on, by new path and new line number. Only
/// they are kept: a diff can have millions of lines.
fn diff_lines(diff: &str, wanted: &HashSet<(&str, u64)>) -> HashMap<(String, u64), DiffLine> {
    let mut lines = HashMap::new();
    let (mut old_path, mut new_path) = (String::new(), String::new());
    // The next line numbers of the current hunk, and how many lines of each side are left in it.
    let (mut old, mut new, mut old_left, mut new_left) = (0u64, 0u64, 0u64, 0u64);
    let name = |side: &str| {
        let side = side.trim_end_matches('\t');
        side.split_once('/')
            .map_or(side, |(_, path)| path)
            .to_string()
    };
    for line in diff.lines() {
        if old_left > 0 || new_left > 0 {
            let (in_old, in_new) = match line.chars().next() {
                Some('-') => (true, false),
                Some('+') => (false, true),
                Some('\\') => continue,
                _ => (true, true),
            };
            if in_new {
                if wanted.contains(&(new_path.as_str(), new)) {
                    let old_line = in_old.then_some(old);
                    let old_path = old_path.clone();
                    lines.insert((new_path.clone(), new), DiffLine { old_path, old_line });
                }
                new += 1;
                new_left = new_left.saturating_sub(1);
            }
            if in_old {
                old += 1;
                old_left = old_left.saturating_sub(1);
            }
        } else if let Some(side) = line.strip_prefix("--- ") {
            old_path = name(side);
        } else if let Some(side) = line.strip_prefix("+++ ") {
            new_path = name(side);
            if old_path == "/dev/null" || old_path == "dev/null" {
                old_path = new_path.clone();
            }
        } else if let Some(hunk) = line.strip_prefix("@@ -") {
            let mut sides = hunk.split([' ', '+']).filter(|s| !s.is_empty());
            let range = |side: Option<&str>| {
                let side = side.unwrap_or_default();
                let (start, count) = side.split_once(',').unwrap_or((side, "1"));
                (start.parse().unwrap_or(0), count.parse().unwrap_or(0))
            };
            (old, old_left) = range(sides.next());
            (new, new_left) = range(sides.next());
        }
    }
    lines
}

fn gitlab(
    api: &Api,
    mr: &str,
    head: &str,
    review: &Value,
    lines: &HashMap<(String, u64), DiffLine>,
) -> Result<(), String> {
    // Newest first.
    let versions = api.items(&format!("{mr}/versions"))?;
    let latest = versions.first().unwrap_or(&Value::Null);
    // Read before anything is posted, so what is posted now is not among them.
    let old = old_notes(api, mr)?;
    // The reviewed lines are those of the reviewed head: on any other they would point elsewhere.
    let moved = latest["head_commit_sha"] != head;
    let none = HashMap::new();
    let (placed, mut outside) = place(review, if moved { &none } else { lines });
    // Each line comment with its position.
    let comments: Vec<(String, Value)> = placed
        .iter()
        .map(|(finding, place)| {
            let mut position = json!({
                "position_type": "text",
                "base_sha": latest["base_commit_sha"],
                "start_sha": latest["start_commit_sha"],
                "head_sha": latest["head_commit_sha"],
                "old_path": place.old_path,
                "new_path": finding["file"],
                "new_line": finding["line"],
            });
            if let Some(old) = place.old_line {
                position["old_line"] = json!(old);
            }
            (comment(finding), position)
        })
        .collect();
    let mut body = summary(review, &outside);
    // An old summary is edited where it is; only a first one is posted.
    let first = old.summary.is_none().then_some(body.as_str());
    let discussions = format!("{mr}/discussions");
    let drafted = publish_drafts(api, mr, &comments, first);
    if drafted != Drafts::Published {
        for ((comment, position), (finding, _)) in comments.iter().zip(&placed) {
            let discussion = json!({"body": comment, "position": position});
            // GitLab can refuse a position; the summary then carries the finding.
            if api.call("POST", &discussions, Some(&discussion)).is_err() {
                outside.push(finding);
            }
        }
        body = summary(review, &outside);
        if old.summary.is_none() {
            api.call("POST", &discussions, Some(&json!({"body": body})))?;
        }
    }
    if let Some((discussion, note)) = old.summary {
        let endpoint = format!("{discussions}/{discussion}/notes/{note}");
        api.call("PUT", &endpoint, Some(&json!({"body": body})))?;
    }
    for discussion in old.open_threads {
        let endpoint = format!("{discussions}/{discussion}");
        api.call("PUT", &endpoint, Some(&json!({"resolved": true})))?;
    }
    if drafted == Drafts::LeftBehind {
        return Err(
            "the review went out as discussions, but draft notes orq could not remove are \
             left unpublished on the merge request; delete them there"
                .to_string(),
        );
    }
    Ok(())
}

/// The findings of `review` on a line of the diff, each with that line, and those outside it.
fn place<'a>(
    review: &'a Value,
    lines: &'a HashMap<(String, u64), DiffLine>,
) -> (Vec<(&'a Value, &'a DiffLine)>, Vec<&'a Value>) {
    let mut placed = Vec::new();
    let mut outside = Vec::new();
    for finding in list(&review["findings"]) {
        let file = text(&finding["file"]).to_string();
        let line = finding["line"].as_u64().unwrap_or_default();
        match lines.get(&(file, line)) {
            Some(at) => placed.push((finding, at)),
            None => outside.push(finding),
        }
    }
    (placed, outside)
}

/// A pull request of a repository.
struct PullRequest<'a> {
    owner: &'a str,
    name: &'a str,
    number: u64,
}

impl<'a> PullRequest<'a> {
    fn new(path: &'a str, id: &str) -> Result<Self, String> {
        let unusable = || "the pull request cannot be addressed".to_string();
        let (owner, name) = path.split_once('/').ok_or_else(unusable)?;
        let number = id.parse().map_err(|_| unusable())?;
        Ok(Self {
            owner,
            name,
            number,
        })
    }

    /// The REST endpoint of its reviews.
    fn reviews(&self) -> String {
        format!(
            "repos/{}/{}/pulls/{}/reviews",
            self.owner, self.name, self.number
        )
    }

    /// The nodes of its `connection` with `fields`, over all pages.
    fn nodes(
        &self,
        api: &Api,
        operation: &str,
        connection: &str,
        fields: &str,
    ) -> Result<Vec<Value>, String> {
        let query = format!(
            "query {operation}($owner:String!,$name:String!,$number:Int!,$endCursor:String){{\
             repository(owner:$owner,name:$name){{pullRequest(number:$number){{\
             {connection}(first:100,after:$endCursor){{pageInfo{{hasNextPage endCursor}} \
             nodes{{{fields}}}}}}}}}}}"
        );
        let variables = [
            "-f".to_string(),
            format!("owner={}", self.owner),
            "-f".to_string(),
            format!("name={}", self.name),
            "-F".to_string(),
            format!("number={}", self.number),
            "--paginate".to_string(),
        ];
        let answer = api.graphql(operation, &query, &variables)?;
        // Paginating prints one answer a page.
        let mut nodes = Vec::new();
        for page in serde_json::Deserializer::from_str(&answer).into_iter::<Value>() {
            let page = page.map_err(|_| format!("{operation}: the answer is not JSON"))?;
            let found = &page["data"]["repository"]["pullRequest"][connection]["nodes"];
            nodes.extend_from_slice(list(found));
        }
        Ok(nodes)
    }
}

/// What an earlier delivery review of a pull request left on it.
struct OldReviews {
    /// The review that holds its summary.
    summary: Option<u64>,
    /// The unresolved threads of its line comments.
    open_threads: Vec<String>,
}

/// Orq's own earlier reviews of `pull`: those with its marker that this user wrote.
fn old_reviews(api: &Api, pull: &PullRequest) -> Result<OldReviews, String> {
    let ours = |written: &Value, marker: &str| {
        written["viewerDidAuthor"] == true && text(&written["body"]).starts_with(marker)
    };
    let reviews = pull.nodes(
        api,
        "OrqReviews",
        "reviews",
        "databaseId body viewerDidAuthor",
    )?;
    let threads = pull.nodes(
        api,
        "OrqThreads",
        "reviewThreads",
        "id isResolved comments(first:1){nodes{body viewerDidAuthor}}",
    )?;
    Ok(OldReviews {
        summary: reviews
            .iter()
            .find(|review| ours(review, SUMMARY_MARKER))
            .and_then(|review| review["databaseId"].as_u64()),
        open_threads: threads
            .iter()
            .filter(|thread| {
                thread["isResolved"] == false
                    && ours(&thread["comments"]["nodes"][0], FINDING_MARKER)
            })
            .filter_map(|thread| thread["id"].as_str().map(str::to_string))
            .collect(),
    })
}

/// Post one review of comments to `pull`: the summary as its body and a line comment for each
/// finding on the diff. It never approves or requests changes. An earlier delivery review has its
/// summary replaced and its line comments resolved.
fn github(
    api: &Api,
    pull: &PullRequest,
    head: &str,
    review: &Value,
    lines: &HashMap<(String, u64), DiffLine>,
) -> Result<(), String> {
    // Read before anything is posted, so what is posted now is not among them.
    let old = old_reviews(api, pull)?;
    let (placed, outside) = place(review, lines);
    let comments: Vec<Value> = placed
        .iter()
        .map(|(finding, _)| {
            json!({
                "path": finding["file"],
                "line": finding["line"],
                "side": "RIGHT",
                "body": comment(finding),
            })
        })
        .collect();
    let new = |body: &str, comments: &[Value]| {
        let new = json!({
            "commit_id": head,
            "event": "COMMENT",
            "body": body,
            "comments": comments,
        });
        api.call("POST", &pull.reviews(), Some(&new)).map(|_| ())
    };
    // An old summary is edited where it is; a new review then only carries the line comments.
    let edit = |id: u64, body: &str| {
        let endpoint = format!("{}/{id}", pull.reviews());
        api.call("PUT", &endpoint, Some(&json!({"body": body})))
            .map(|_| ())
    };
    let post = |findings: &[&Value], comments: &[Value]| match old.summary {
        None => new(&summary(review, findings), comments),
        Some(id) => {
            edit(id, &summary(review, findings))?;
            if comments.is_empty() {
                return Ok(());
            }
            let note = "New line comments; the delivery review above is updated.";
            new(&format!("{FINDING_MARKER}\n{note}"), comments)
        }
    };
    if let Err(refused) = post(&outside, &comments) {
        // GitHub refuses a whole review for one line comment it cannot place.
        if comments.is_empty() {
            return Err(refused);
        }
        let all: Vec<&Value> = list(&review["findings"]).iter().collect();
        post(&all, &[])?;
    }
    let resolve = "mutation OrqResolve($threadId:ID!){\
                   resolveReviewThread(input:{threadId:$threadId}){thread{id}}}";
    for thread in old.open_threads {
        let variables = ["-f".to_string(), format!("threadId={thread}")];
        api.graphql("OrqResolve", resolve, &variables)?;
    }
    Ok(())
}

/// What an earlier delivery review of the same request left on it.
#[derive(Default)]
struct OldNotes {
    /// The discussion and note of its summary.
    summary: Option<(String, u64)>,
    /// The discussions of its line comments that are not resolved.
    open_threads: Vec<String>,
}

/// Orq's own earlier notes of the merge request at `mr`: those with its marker that this user wrote.
fn old_notes(api: &Api, mr: &str) -> Result<OldNotes, String> {
    let mut old = OldNotes::default();
    let mut me = None;
    for discussion in api.items(&format!("{mr}/discussions"))? {
        let note = &discussion["notes"][0];
        let body = text(&note["body"]);
        // The id goes into an endpoint, so only a plain one is taken.
        let id = text(&discussion["id"]);
        if !is_ours(body) || id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        if me.is_none() {
            me = Some(signed_in_user(api, mr)?);
        }
        if note["author"]["id"].as_u64() != me {
            continue;
        }
        if body.starts_with(SUMMARY_MARKER) {
            if let Some(note) = note["id"].as_u64() {
                old.summary.get_or_insert((id.to_string(), note));
            }
        } else if note["resolvable"] == true && note["resolved"] == false {
            old.open_threads.push(id.to_string());
        }
    }
    Ok(old)
}

/// The id of the user the CLI is signed in as; for a token that may not read it, that of the
/// author of the merge request at `mr`, which orq opens with that token.
fn signed_in_user(api: &Api, mr: &str) -> Result<u64, String> {
    let id = |endpoint: &str, field: fn(&Value) -> &Value| -> Result<u64, String> {
        let answer: Value = serde_json::from_str(&api.call("GET", endpoint, None)?)
            .map_err(|_| format!("GET {endpoint}: the answer is not JSON"))?;
        field(&answer)
            .as_u64()
            .ok_or_else(|| format!("GET {endpoint}: the answer names no user"))
    };
    id("user", |user| &user["id"]).or_else(|_| id(mr, |request| &request["author"]["id"]))
}

/// What came of publishing a review as draft notes.
#[derive(PartialEq)]
enum Drafts {
    Published,
    /// Nothing went out, and none of orq's drafts is left.
    NotPublished,
    /// Nothing went out, and drafts of orq's may be left on the merge request.
    LeftBehind,
}

/// Post `comments` and `summary` as one review of draft notes published together. Drafts that
/// cannot be published are deleted: they would otherwise go out with a later review.
fn publish_drafts(
    api: &Api,
    mr: &str,
    comments: &[(String, Value)],
    summary: Option<&str>,
) -> Drafts {
    if comments.is_empty() && summary.is_none() {
        return Drafts::Published;
    }
    let drafts = format!("{mr}/draft_notes");
    // Publishing publishes every draft of this user, so none may be a person's. An earlier try's
    // own leftovers are removed.
    match delete_own_drafts(api, &drafts) {
        Ok((_, true)) => return Drafts::LeftBehind,
        Ok((false, false)) => {}
        Ok((true, false)) | Err(_) => return Drafts::NotPublished,
    }
    let published = comments
        .iter()
        .map(|(body, position)| json!({"note": body, "position": position}))
        .chain(summary.map(|summary| json!({"note": summary})))
        .try_for_each(|note| api.call("POST", &drafts, Some(&note)).map(|_| ()))
        .and_then(|()| api.call("POST", &format!("{drafts}/bulk_publish"), None));
    if published.is_ok() {
        return Drafts::Published;
    }
    // The drafts are listed again: a call that failed may still have made one.
    match delete_own_drafts(api, &drafts) {
        Ok((_, false)) => Drafts::NotPublished,
        _ => Drafts::LeftBehind,
    }
}

/// Delete orq's own draft notes listed at `drafts`. The answer is whether a person's drafts are
/// there too, and whether one of orq's could not be deleted.
fn delete_own_drafts(api: &Api, drafts: &str) -> Result<(bool, bool), String> {
    let (mut theirs, mut left) = (false, false);
    for draft in api.items(drafts)? {
        if is_ours(text(&draft["note"])) {
            let endpoint = format!("{drafts}/{}", draft["id"]);
            left |= api.call("DELETE", &endpoint, None).is_err();
        } else {
            theirs = true;
        }
    }
    Ok((theirs, left))
}

/// Whether `body` is one orq posted: its marker is at the start, where quoting one cannot put it.
fn is_ours(body: &str) -> bool {
    body.starts_with(SUMMARY_MARKER) || body.starts_with(FINDING_MARKER)
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// The body of the line comment of `finding`.
fn comment(finding: &Value) -> String {
    inert(&format!("{FINDING_MARKER}\n{}", detail(finding)))
}

/// `body` with no line GitLab would run as a quick action (`/merge`): a line that starts with a
/// slash has it escaped, so it is shown. Every posted body goes through this, as the reviewer's
/// words are untrusted.
fn inert(body: &str) -> String {
    body.split_inclusive(['\n', '\r'])
        .map(|line| {
            let words = line.trim_start();
            match words.starts_with('/') {
                true => format!("{}\\{words}", &line[..line.len() - words.len()]),
                false => line.to_string(),
            }
        })
        .collect()
}

/// The reviewer's words with no HTML of their own and no open code fence, so that they neither
/// end a folded part nor hide what follows it. A `<` inside a code span is left as it is.
fn safe(value: &Value) -> String {
    let words = text(value)
        .replace("```", "\\`\\`\\`")
        .replace("~~~", "\\~\\~\\~");
    words
        .split('\n')
        .map(|line| {
            let parts: Vec<&str> = line.split('`').collect();
            // Where the code spans are is only clear with single, paired backticks.
            if parts.len().is_multiple_of(2) ||line.contains("\\`") || line.contains("``") {
                return line.replace('<', "&lt;");
            }
            let escaped: Vec<String> = parts
                .iter()
                .enumerate()
                .map(|(n, part)| match n % 2 {
                    0 => part.replace('<', "&lt;"),
                    _ => part.to_string(),
                })
                .collect();
            escaped.join("`")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `content` folded away under `title`.
fn folded(title: &str, content: &str) -> String {
    format!(
        "\n<details><summary>{title}</summary>\n\n{}\n\n</details>\n",
        content.trim()
    )
}

/// The place of `value`'s file and line, in code.
fn code_place(value: &Value) -> String {
    let file = text(&value["file"]).replace(['`', '\n'], "'");
    format!("`{file}:{}`", value["line"])
}

/// What goes wrong, in the reviewer's plain sentence; its problem, for a review from before them.
fn sentence(finding: &Value) -> String {
    match finding["plain"].as_str() {
        Some(_) => safe(&finding["plain"]),
        None => safe(&finding["problem"]),
    }
}

/// What the second look says of `finding` and why, when it judged it.
fn second_look(finding: &Value) -> Option<String> {
    let judged = &finding["second_look"];
    let answer = judged["answer"].as_str()?;
    Some(format!(
        "Second look: {answer}. {}",
        safe(&judged["reason"])
    ))
}

/// What `finding` says where it is posted in full: what goes wrong and what the second look says of
/// it, then folded, the problem, what to do about it and why, the failure and what to check.
fn detail(finding: &Value) -> String {
    let judged = second_look(finding).map_or_else(String::new, |said| format!("\n\n{said}"));
    let mut details = String::new();
    if finding["plain"].is_string() {
        details.push_str(&format!("{}\n\n", safe(&finding["problem"])));
    }
    if let Some(action) = finding["action"].as_str() {
        details.push_str(&format!("Action: {action}. {}\n\n", safe(&finding["why"])));
    }
    details.push_str(&format!(
        "Failure: {}\n\nCheck: {}",
        safe(&finding["failure_scenario"]),
        safe(&finding["check"]),
    ));
    format!(
        "**{}** {}{judged}\n{}",
        text(&finding["severity"]),
        sentence(finding),
        folded("Details", &details),
    )
}

/// What a finding of a recommended review can call for, in the order the summary lists them, each
/// with its heading.
const ACTIONS: [(&str, &str); 4] = [
    ("fix now", "Fix now"),
    ("new feature", "New feature"),
    ("optional", "Optional"),
    ("no action", "No action"),
];

/// The groups of findings that are folded away, each with its title.
const FOLDED: [(&str, &str); 2] = [
    ("skipped", "Skipped by the second look"),
    ("optional", "Optional or no action"),
];

/// A finding's entry in the summary: in full when it is `outside` the diff, else in one line, its
/// line comment saying the rest.
fn entry(finding: &Value, outside: &[&Value]) -> String {
    let at = code_place(finding);
    if outside.iter().any(|o| std::ptr::eq(*o, finding)) {
        return format!("\n{at}\n\n{}", detail(finding));
    }
    let judged = second_look(finding).map(|said| format!(" {said}"));
    format!(
        "\n- {at} **{}** {}{}\n",
        text(&finding["severity"]),
        sentence(finding),
        judged.unwrap_or_default()
    )
}

/// Every finding of a recommended `review`: under its action those that are shown open, then the
/// folded groups with how many each holds.
fn findings_by_action(review: &Value, outside: &[&Value]) -> String {
    let findings = list(&review["findings"]);
    let mut body = String::new();
    for (action, heading) in ACTIONS {
        let listed: String = findings
            .iter()
            .filter(|finding| finding["action"] == action && finding["fold"].is_null())
            .map(|finding| entry(finding, outside))
            .collect();
        if !listed.is_empty() {
            body.push_str(&format!("\n### {heading}\n{listed}"));
        }
    }
    for (group, title) in FOLDED {
        let held: Vec<String> = findings
            .iter()
            .filter(|finding| finding["fold"] == group)
            .map(|finding| entry(finding, outside))
            .collect();
        if !held.is_empty() {
            let title = format!("{title} ({})", held.len());
            body.push_str(&folded(&title, &held.concat()));
        }
    }
    body
}

/// How many findings of `review` are worth fixing: what the second look says, or else how many the
/// reviewer says to fix now.
fn worth_fixing(review: &Value) -> String {
    if let Some(said) = review["worth_fixing"].as_str() {
        return said.to_string();
    }
    let findings = list(&review["findings"]).iter();
    match findings.filter(|f| f["action"] == "fix now").count() {
        0 => "none to fix now".to_string(),
        count => format!("{count} to fix now"),
    }
}

/// The summary: the reviewer's summary and recommendation (or, for a review from before them, the
/// overall verdict), with how many findings are worth fixing and that the second look is missing,
/// the findings (all of them, or those `outside` the diff), and, folded, the reason for the
/// recommendation, the areas without a finding and where to look. A review that says what it
/// checked in each area has them in a table, before the rest.
fn summary(review: &Value, outside: &[&Value]) -> String {
    let recommendation = review["recommendation"].as_str();
    let mut opening = match recommendation {
        Some(recommendation) => format!(
            "{}\n\n**Recommendation:** {recommendation}: {}",
            safe(&review["summary"]),
            worth_fixing(review),
        ),
        None => format!("**Verdict:** {}", text(&review["verdict"])),
    };
    if let Some(reason) = review["second_look_missing"].as_str() {
        opening.push_str(&format!("\n\nThe second look is missing: {reason}."));
    }
    if recommendation.is_some() {
        opening.push('\n');
        opening.push_str(&folded("Why", &safe(&review["recommendation_reason"])));
    }
    let places: String = list(&review["where_to_look"])
        .iter()
        .map(|at| format!("- {} {}\n", code_place(at), safe(&at["why"])))
        .collect();
    let look = folded("Where to look", &places);
    let mut findings = String::new();
    if recommendation.is_some() {
        findings.push_str(&findings_by_action(review, outside));
    } else if !outside.is_empty() {
        findings.push_str("\n### Findings outside the diff\n");
        for finding in outside {
            findings.push_str(&format!("\n{}\n\n{}", code_place(finding), detail(finding)));
        }
    }
    let rest = match orq_core::review_report::clean_area_lines(review) {
        Some(clean) => {
            let clean: String = clean
                .into_iter()
                .map(|line| format!("\n{}\n", safe(&Value::from(line))))
                .collect();
            let areas = if clean.is_empty() {
                clean
            } else {
                folded("Areas", &clean)
            };
            format!("{findings}{areas}{look}")
        }
        None => format!("{}{look}{findings}", folded("Areas", &area_table(review))),
    };
    inert(&format!(
        "{SUMMARY_MARKER}\n## Delivery review\n\n{opening}\n{rest}"
    ))
}

/// The areas of a review that says what it checked in each.
fn area_table(review: &Value) -> String {
    let mut table = "| Area | Verdict | Checked |\n|---|---|---|\n".to_string();
    let cell = |value: &Value| safe(value).replace('|', "\\|").replace('\n', " ");
    for area in list(&review["areas"]) {
        table.push_str(&format!(
            "| {} | {} | {} |\n",
            cell(&area["title"]),
            cell(&area["verdict"]),
            cell(&area["checked"])
        ));
    }
    table
}
