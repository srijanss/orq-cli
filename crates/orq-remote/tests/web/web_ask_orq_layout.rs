//! The Ask orq panel's layout, in headless Chromium at a phone's size (390x844) and a desktop's (1280x800), with a
//! chat long enough to scroll: the composer stays at the panel's bottom and only the conversation scrolls; the Tools
//! menu, the run picker and an action form open above the composer and fit between the panel's head and the
//! composer (what doesn't fit scrolls inside them, and the option the arrow keys pick scrolls into view); a card a
//! tool or an action adds is scrolled into view below the head; and on a phone the head pads the status area with a
//! solid background.

use crate::web_ask_orq_tab::FAKE;
use crate::web_chromium;

use serde_json::{json, Value};

const CHAT: &str = "chat-aaaaaaaaaaaaaaaaaa";
const CHAT_PATH: &str = "/api/projects/alpha/chats/chat-aaaaaaaaaaaaaaaaaa";
const PHONE: (u32, u32) = (390, 844);
const DESKTOP: (u32, u32) = (1280, 800);
/// A phone with its keyboard open: much less height for the panel.
const PHONE_TYPING: (u32, u32) = (390, 500);

fn reply(body: Value) -> Value {
    json!({"status": 200, "body": body})
}

fn route(method: &str, path: &str, replies: Vec<Value>) -> Value {
    json!({"method": method, "path": path, "replies": replies})
}

fn chat() -> Value {
    json!({"id": CHAT, "title": "Why did it fail", "session_id": null, "model": "claude-opus-5-5", "effort": null, "context": {"kind": "project"}, "created_at": "2026-11-25T10:00:00Z", "last_message_at": "2026-11-25T10:05:00Z", "running": false})
}

/// A finished turn long enough that the conversation scrolls at both sizes.
fn long_chat() -> Vec<Value> {
    let mut items = vec![
        json!({"type": "user", "turn": 1, "text": "Tell me everything", "state": "done", "reason": null}),
    ];
    items.extend((0..40).map(|i| json!({"type": "assistant", "text": format!("Paragraph {i} of the answer, long enough to take a line or two in the panel.")})));
    items.push(json!({"type": "result", "cost": 0.01, "duration_ms": 12000, "error": null}));
    items
}

fn read(items: Vec<Value>) -> Value {
    reply(json!({"chat": chat(), "items": items, "rules": [], "running": false}))
}

/// What every page needs: the project, the settings (an agent set, remote actions on), the chat (read as
/// `reads` in turn), its stream (held open), and 40 runs for the run picker.
fn routes(reads: Vec<Value>) -> Vec<Value> {
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    let settings = json!({"settings": {"implementer": null, "reviewer": null, "ask_orq_agent": {"harness": "claude", "model": "claude-opus-5-5", "effort": null}, "models": [], "remote_actions": true, "version": "v-1"}});
    let runs: Vec<Value> = (0..40)
        .map(|i| json!({"run_id": format!("run-17950000{i:02}-1-1"), "feature": format!("feature-{i}"), "state": "done"}))
        .collect();
    vec![
        route(
            "GET",
            "/api/projects",
            vec![reply(json!({"projects": [project]}))],
        ),
        route("GET", "/api/settings", vec![reply(settings)]),
        route(
            "GET",
            "/api/projects/alpha/chats",
            vec![reply(json!({"chats": [chat()]}))],
        ),
        route(
            "GET",
            &format!("{CHAT_PATH}/stream"),
            vec![
                json!({"status": 200, "hold": true, "stream": [{"after": 0, "text": ": connected\n\n"}]}),
            ],
        ),
        route("GET", CHAT_PATH, reads),
        route(
            "GET",
            "/api/projects/alpha/runs?limit=20",
            vec![reply(json!({"runs": runs}))],
        ),
        route(
            "GET",
            "/api/projects/alpha/features",
            vec![reply(json!({"features": []}))],
        ),
        route(
            "POST",
            &format!("{CHAT_PATH}/tools/*"),
            vec![reply(json!({}))],
        ),
        route(
            "POST",
            &format!("{CHAT_PATH}/actions/*"),
            vec![reply(json!({}))],
        ),
    ]
}

/// The chat open in the panel at `size`, read as `reads` in turn, after `steps`; `before` runs before the app loads.
fn open(size: (u32, u32), reads: Vec<Value>, steps: Vec<Value>, before: &str) -> Option<Value> {
    let chromium = web_chromium::binary()?;
    let init = before.to_string()
        + &FAKE.replace(
            "__API__",
            &json!({"routes": routes(reads), "session": true})
                .to_string()
                .replace("</", "<\\/"),
        );
    let mut all = vec![json!({"wait": "[data-ask-item=assistant]", "text": "Paragraph 39"})];
    all.extend(steps);
    let result = web_chromium::measure_sized(
        &chromium,
        size,
        &format!("/projects/alpha/reviews?ask={CHAT}"),
        &[],
        Value::Array(all),
        &init,
        std::time::Duration::from_secs(60),
    )
    .result;
    assert!(result.get("error").is_none(), "{result}");
    Some(result)
}

fn eval<'a>(result: &'a Value, name: &str) -> &'a Value {
    &result["evals"][name]
}

/// Where the panel's composer is against the panel, as the page opened, with the conversation scrolled to its top,
/// then to its end; and which of the panel and the conversation scroll.
const PINNED: &str = r#"
var panel = document.querySelector('[data-ask-panel]');
var body = panel.querySelector('[data-ask-conversation]');
var composer = panel.querySelector('[data-ask-composer]');
function at() { return {panel: Math.round(panel.getBoundingClientRect().bottom), composer: Math.round(composer.getBoundingClientRect().bottom)}; }
var opened = at();
body.scrollTop = 0;
var top = at();
body.scrollTop = body.scrollHeight;
var end = at();
return {opened: opened, top: top, end: end, viewport: innerHeight, panelTop: Math.round(panel.getBoundingClientRect().top),
  body: {overflow: getComputedStyle(body).overflowY, scrolls: body.scrollHeight > body.clientHeight + 100},
  panelScrolls: panel.scrollHeight > panel.clientHeight + 1, panelOverflow: getComputedStyle(panel).overflowY};
"#;

/// Whether `box` (the open menu, picker or form) fits between the panel's head and the composer, inside the panel,
/// and which of the items `items_js` lists (an expression over `menu`: the group headings, the first and last
/// options...) can't be brought into view in it by scrolling it.
fn fits(box_selector: &str, items_js: &str) -> String {
    format!(
        r#"
var panel = document.querySelector('[data-ask-panel]');
var menu = document.querySelector('{box_selector}');
if (menu === null) return {{missing: true}};
var head = panel.querySelector('.ask-head').getBoundingClientRect();
var composer = panel.querySelector('[data-ask-composer]').getBoundingClientRect();
var sheet = panel.getBoundingClientRect();
var box = menu.getBoundingClientRect();
var items = ({items_js}).filter(function (item) {{ return item !== undefined && item !== null; }});
var unreached = [];
items.forEach(function (item) {{
  menu.scrollTop += item.getBoundingClientRect().top - menu.getBoundingClientRect().top;
  var r = item.getBoundingClientRect();
  var m = menu.getBoundingClientRect();
  var seen = r.top >= m.top - 1 && r.bottom <= m.bottom + 1 && r.top >= head.bottom - 1 && r.bottom <= innerHeight + 1 && r.left >= sheet.left - 1 && r.right <= sheet.right + 1;
  if (!seen) unreached.push((item.textContent || '').trim().slice(0, 30) + ' ' + JSON.stringify([Math.round(r.top), Math.round(r.bottom), Math.round(m.top), Math.round(m.bottom)]));
}});
return {{items: items.length, unreached: unreached, top: Math.round(box.top), bottom: Math.round(box.bottom), left: Math.round(box.left), right: Math.round(box.right),
  headBottom: Math.round(head.bottom), composerTop: Math.round(composer.top), panelLeft: Math.round(sheet.left), panelRight: Math.round(sheet.right), viewport: innerHeight}};
"#
    )
}

/// Asserts the measured `fit` of `what` at `size`: inside the panel between its head and the composer, every item
/// reachable, and on a phone as wide as the panel (less a small margin).
fn assert_fits(fit: &Value, what: &str, size: (u32, u32)) {
    assert_ne!(fit["missing"], true, "{what} is open at {size:?}: {fit}");
    assert!(
        fit["items"].as_i64().unwrap() >= 2,
        "{what} lists its items at {size:?}: {fit}"
    );
    assert!(
        fit["top"].as_i64() >= fit["headBottom"].as_i64(),
        "{what}'s top is not above the head's bottom at {size:?}: {fit}"
    );
    assert!(
        fit["bottom"].as_i64() <= fit["composerTop"].as_i64(),
        "{what} is above the composer at {size:?}: {fit}"
    );
    assert!(
        fit["left"].as_i64() >= fit["panelLeft"].as_i64()
            && fit["right"].as_i64() <= fit["panelRight"].as_i64(),
        "the panel cuts nothing of {what} off at {size:?}: {fit}"
    );
    assert_eq!(
        fit["unreached"],
        json!([]),
        "every item of {what} can be seen at {size:?}: {fit}"
    );
    if size.0 < 768 {
        let panel = fit["panelRight"].as_i64().unwrap() - fit["panelLeft"].as_i64().unwrap();
        let width = fit["right"].as_i64().unwrap() - fit["left"].as_i64().unwrap();
        assert!(
            width >= panel - 20,
            "on a phone {what} is a sheet as wide as the panel: {fit}"
        );
    }
}

fn assert_pinned(place: &Value, size: (u32, u32)) {
    for state in ["opened", "top", "end"] {
        let diff =
            place[state]["panel"].as_i64().unwrap() - place[state]["composer"].as_i64().unwrap();
        assert!(
            diff.abs() <= 1,
            "the composer's bottom is the panel's bottom ({state}) at {size:?}: {place}"
        );
    }
    assert!(
        (place["end"]["panel"].as_i64().unwrap() - place["viewport"].as_i64().unwrap()).abs() <= 1,
        "the panel ends at the viewport's bottom at {size:?}: {place}"
    );
    assert_eq!(
        place["body"]["overflow"], "auto",
        "the conversation scrolls at {size:?}: {place}"
    );
    assert_eq!(
        place["body"]["scrolls"], true,
        "the chat is long enough to scroll at {size:?}: {place}"
    );
    assert_eq!(
        place["panelScrolls"], false,
        "the panel itself does not scroll at {size:?}: {place}"
    );
}

/// The items a menu must show: `headings` (each one), then its first and last options.
fn ends_and(headings: &str) -> String {
    format!("(function () {{ var all = menu.querySelectorAll('[role=option]'); return Array.prototype.slice.call(menu.querySelectorAll('{headings}')).concat([all[0], all[all.length - 1]]); }})()")
}

const TOOLS_HEADINGS: &str = "[data-ask-tools-group]";

fn tools_menu(size: (u32, u32)) -> Option<Value> {
    let result = open(
        size,
        vec![read(long_chat())],
        vec![
            json!({"click": "[data-ask-tools-button]"}),
            json!({"wait": "[data-ask-tools-menu] [data-ask-tool=propose_mcp_sync]"}),
            json!({"eval": "fit", "js": fits("[data-ask-tools-menu]", &ends_and(TOOLS_HEADINGS))}),
        ],
        "",
    )?;
    Some(eval(&result, "fit").clone())
}

/// A queue tool card of ten lines (it shows open).
fn queue_card() -> Value {
    let entries: Vec<Value> = (0..10)
        .map(|i| json!({"feature": format!("queued-{i}"), "state": "waiting", "run": null}))
        .collect();
    json!({"type": "tool_card", "tool": "queue_list", "title": "Queue", "arguments": {}, "result": {"queue": {"paused": null, "entries": entries}}})
}

/// Where the newest `selector` card's top is against the conversation's visible area and the head.
fn card_place(selector: &str) -> String {
    format!(
        r#"
var panel = document.querySelector('[data-ask-panel]');
var body = panel.querySelector('[data-ask-conversation]');
var cards = body.querySelectorAll('{selector}');
if (cards.length === 0) return {{missing: true}};
var card = cards[cards.length - 1].getBoundingClientRect();
var seen = body.getBoundingClientRect();
return {{top: Math.round(card.top), bodyTop: Math.round(seen.top), bodyBottom: Math.round(seen.bottom), headBottom: Math.round(panel.querySelector('.ask-head').getBoundingClientRect().bottom), scrollTop: Math.round(body.scrollTop)}};
"#
    )
}

fn assert_card_seen(place: &Value, what: &str, size: (u32, u32)) {
    assert_ne!(
        place["missing"], true,
        "{what} is in the chat at {size:?}: {place}"
    );
    let top = place["top"].as_i64().unwrap();
    assert!(
        top >= place["bodyTop"].as_i64().unwrap() && top >= place["headBottom"].as_i64().unwrap(),
        "{what}'s top is not under the head at {size:?}: {place}"
    );
    assert!(
        top < place["bodyBottom"].as_i64().unwrap() - 20,
        "{what}'s top is in view at {size:?}: {place}"
    );
}

#[test]
fn the_composer_stays_at_the_panels_bottom_and_only_the_conversation_scrolls_on_a_phone_and_beside_the_page(
) {
    for size in [PHONE, DESKTOP] {
        let Some(result) = open(
            size,
            vec![read(long_chat())],
            vec![json!({"eval": "place", "js": PINNED})],
            "",
        ) else {
            return;
        };
        assert_pinned(eval(&result, "place"), size);
    }
}

/// Eight lines typed in the message box, so the composer is as tall as it grows.
fn eight_lines() -> Value {
    json!({"type": "[data-ask-input]", "value": "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight"})
}

/// How `box_selector` fits once `opening` opened it at `size` (after eight lines typed when `typed`).
fn raised(
    size: (u32, u32),
    typed: bool,
    opening: Vec<Value>,
    box_selector: &str,
    items_js: &str,
) -> Option<Value> {
    let mut steps = vec![json!({"wait": "[data-ask-input]"})];
    if typed {
        steps.push(eight_lines());
    }
    steps.extend(opening);
    steps.push(json!({"eval": "fit", "js": fits(box_selector, items_js)}));
    let result = open(size, vec![read(long_chat())], steps, "")?;
    Some(eval(&result, "fit").clone())
}

#[test]
fn the_tools_menu_the_run_picker_and_an_action_form_fit_between_the_head_and_the_composer_and_scroll_inside(
) {
    let tools = || {
        vec![
            json!({"click": "[data-ask-tools-button]"}),
            json!({"wait": "[data-ask-tools-menu] [data-ask-tool=propose_mcp_sync]"}),
        ]
    };
    let picker = || {
        let mut steps = tools();
        steps.extend([
            json!({"click": "[data-ask-tool=get_run]"}),
            json!({"wait": "[data-ask-picker-choice]"}),
        ]);
        steps
    };
    let form = || {
        let mut steps = tools();
        steps.extend([
            json!({"click": "[data-ask-tool=propose_draft]"}),
            json!({"wait": "[data-ask-action-form] [data-ask-action-submit]"}),
        ]);
        steps
    };
    let form_items = "Array.prototype.slice.call(menu.querySelectorAll('strong, label, [data-ask-action-submit]'))";
    for (size, typed) in [
        (PHONE, false),
        (PHONE_TYPING, true),
        (DESKTOP, false),
        (DESKTOP, true),
    ] {
        let Some(fit) = raised(
            size,
            typed,
            tools(),
            "[data-ask-tools-menu]",
            &ends_and(TOOLS_HEADINGS),
        ) else {
            return;
        };
        assert_fits(&fit, &format!("the Tools menu (typed: {typed})"), size);
        let Some(fit) = raised(
            size,
            typed,
            picker(),
            "[data-ask-tools-menu]",
            &ends_and("[data-ask-run-picker] p"),
        ) else {
            return;
        };
        assert_fits(&fit, &format!("the run picker (typed: {typed})"), size);
        let Some(fit) = raised(size, typed, form(), "[data-ask-action-sheet]", form_items) else {
            return;
        };
        assert_fits(&fit, &format!("the New draft form (typed: {typed})"), size);
    }
}

/// A proposal card taller than the phone's screen: an MCP sync over sixty projects.
fn tall_proposal() -> Value {
    let projects: Vec<Value> = (0..60)
        .map(|i| json!({"project": format!("project-{i}"), "from": "0.7.0", "to": "0.8.0"}))
        .collect();
    json!({"type": "proposal", "id": "proposal-1", "tool": "propose_mcp_sync", "state": "waiting", "summary": "Sync MCP outside-in-tdd", "projects": projects, "outcome": null})
}

/// The chat proposing a pause from its form, read again with `tall_proposal` after it; `before` runs before the app.
fn proposed(size: (u32, u32), before: &str) -> Option<Value> {
    let mut after = long_chat();
    after.push(tall_proposal());
    let result = open(
        size,
        vec![read(long_chat()), read(after)],
        vec![
            json!({"click": "[data-ask-tools-button]"}),
            json!({"click": "[data-ask-tool=propose_queue_pause]"}),
            json!({"click": "[data-ask-action-form] [data-ask-action-submit]"}),
            json!({"wait": "[data-ask-proposal]"}),
            json!({"eval": "card", "js": card_place("[data-ask-proposal]")}),
        ],
        before,
    )?;
    Some(eval(&result, "card").clone())
}

#[test]
fn a_proposal_taller_than_the_conversation_is_seen_from_its_top_below_the_head() {
    for size in [PHONE, DESKTOP] {
        let Some(place) = proposed(size, "") else {
            return;
        };
        assert_card_seen(&place, "the proposal card", size);
        assert!(
            place["scrollTop"].as_i64().unwrap() > 0,
            "the conversation followed the chat to the card: {place}"
        );
    }
}

/// Before the app loads: a press of the Tools button first scrolls the conversation to its top, as a person who
/// scrolled up to read older messages would have.
const SCROLLED_UP: &str = r#"
document.addEventListener('click', function (event) {
  if (event.target.closest && event.target.closest('[data-ask-tools-button]')) {
    var body = document.querySelector('[data-ask-conversation]');
    if (body !== null) body.scrollTop = 0;
  }
}, true);
"#;

#[test]
fn a_card_added_while_the_person_reads_older_messages_leaves_the_conversation_where_it_was() {
    let Some(place) = proposed(PHONE, SCROLLED_UP) else {
        return;
    };
    assert_eq!(
        place["scrollTop"], 0,
        "the conversation stays where the person scrolled to: {place}"
    );
}

/// Before the app loads: once the Tools menu is open, presses Down in it 24 times (to its last option), then marks the
/// body `data-arrowed`.
const ARROW_TO_THE_END: &str = r#"
(function () {
  var pressed = 0;
  var timer = setInterval(function () {
    var menu = document.querySelector('[data-ask-tools-menu]');
    if (menu === null) return;
    if (pressed === 24) {
      clearInterval(timer);
      document.body.setAttribute('data-arrowed', '');
      return;
    }
    menu.dispatchEvent(new KeyboardEvent('keydown', {key: 'ArrowDown', bubbles: true, cancelable: true}));
    pressed += 1;
  }, 30);
})();
"#;

/// Where the option the keys picked is against the menu's visible part.
const PICKED: &str = r#"
var menu = document.querySelector('[data-ask-tools-menu]');
var picked = menu.querySelector('[role=option][aria-selected=true]');
var all = menu.querySelectorAll('[role=option]');
var m = menu.getBoundingClientRect();
var r = picked.getBoundingClientRect();
return {tool: picked.getAttribute('data-ask-tool'), last: all[all.length - 1].getAttribute('data-ask-tool'), top: Math.round(r.top), bottom: Math.round(r.bottom),
  menuTop: Math.round(m.top), menuBottom: Math.round(m.bottom), scrolls: menu.scrollHeight > menu.clientHeight + 1, scrollTop: Math.round(menu.scrollTop)};
"#;

#[test]
fn the_option_picked_with_the_arrow_keys_scrolls_into_view_in_a_menu_that_does_not_fit() {
    let Some(result) = open(
        PHONE_TYPING,
        vec![read(long_chat())],
        vec![
            json!({"wait": "[data-ask-input]"}),
            eight_lines(),
            json!({"click": "[data-ask-tools-button]"}),
            json!({"wait": "body[data-arrowed]"}),
            json!({"eval": "picked", "js": PICKED}),
        ],
        ARROW_TO_THE_END,
    ) else {
        return;
    };
    let picked = eval(&result, "picked");
    assert_eq!(
        picked["tool"], picked["last"],
        "Down went to the last option: {picked}"
    );
    assert_eq!(
        picked["scrolls"], true,
        "the menu is taller than its room, so it scrolls: {picked}"
    );
    assert!(
        picked["top"].as_i64() >= picked["menuTop"].as_i64()
            && picked["bottom"].as_i64() <= picked["menuBottom"].as_i64(),
        "the picked option is in view: {picked}"
    );
}

/// The head's padding, its background, and the conversation's scroll-padding-top, as computed.
const HEAD: &str = r#"
var panel = document.querySelector('[data-ask-panel]');
var head = getComputedStyle(panel.querySelector('.ask-head'));
var body = getComputedStyle(panel.querySelector('[data-ask-conversation]'));
return {padding: head.paddingTop, background: head.backgroundColor, panelPadding: getComputedStyle(panel).paddingTop,
  panelTop: Math.round(panel.getBoundingClientRect().top), scrollPadding: body.scrollPaddingTop};
"#;

#[test]
fn on_a_phone_the_head_pads_the_status_area_on_a_solid_background_and_the_panel_does_not() {
    let css = include_str!("../../web/app.css");
    assert!(
        css.contains(".ask-head { padding-top: calc(0.75rem + env(safe-area-inset-top)); }"),
        "the phone's .ask-head pads the status area"
    );
    assert!(
        !css.lines()
            .any(|line| line.contains(".ask-panel {") && line.contains("safe-area-inset-top")),
        "the panel no longer pads the status area itself, so it is not counted twice"
    );
    let Some(result) = open(
        PHONE,
        vec![read(long_chat())],
        vec![json!({"eval": "head", "js": HEAD})],
        "",
    ) else {
        return;
    };
    let head = eval(&result, "head");
    assert_eq!(
        head["padding"], "12px",
        "headless Chromium has no safe area: 0.75rem: {head}"
    );
    assert_eq!(head["panelPadding"], "0px", "{head}");
    assert_eq!(
        head["panelTop"], 0,
        "the panel starts at the top of the screen: {head}"
    );
    let background = head["background"].as_str().unwrap();
    assert!(
        background != "rgba(0, 0, 0, 0)" && background != "transparent",
        "the head has a solid background: {head}"
    );
    assert_ne!(
        head["scrollPadding"], "auto",
        "the conversation keeps cards below the head: {head}"
    );
}

/// How far the conversation is from its end, and whether its newest item is in view.
const AT_END: &str = r#"
var body = document.querySelector('[data-ask-conversation]');
var items = body.querySelectorAll('[data-ask-item]');
var last = items[items.length - 1].getBoundingClientRect();
var seen = body.getBoundingClientRect();
return {left: Math.round(body.scrollHeight - body.scrollTop - body.clientHeight), lastBottom: Math.round(last.bottom), bodyBottom: Math.round(seen.bottom)};
"#;

#[test]
fn a_conversation_at_its_end_stays_there_when_the_composer_grows() {
    for size in [PHONE, DESKTOP] {
        let Some(result) = open(
            size,
            vec![read(long_chat())],
            vec![
                json!({"wait": "[data-ask-input]"}),
                eight_lines(),
                json!({"eval": "end", "js": AT_END}),
            ],
            "",
        ) else {
            return;
        };
        let end = eval(&result, "end");
        assert!(
            end["left"].as_i64().unwrap() <= 2,
            "the conversation is still at its end at {size:?}: {end}"
        );
        assert!(
            end["lastBottom"].as_i64() <= end["bodyBottom"].as_i64(),
            "the newest item is above the grown composer at {size:?}: {end}"
        );
    }
}

/// Before the app loads: a visual viewport the test moves itself (`window.__viewport` holds its height, offsetTop
/// and scale), as a phone's keyboard, its page scroll and a pinch zoom move the real one.
const FAKE_VIEWPORT: &str = r#"
(function () {
  var state = {width: 390, height: 844, offsetTop: 0, offsetLeft: 0, pageTop: 0, pageLeft: 0, scale: 1};
  var viewport = new EventTarget();
  Object.keys(state).forEach(function (key) {
    Object.defineProperty(viewport, key, {get: function () { return state[key]; }});
  });
  window.__viewport = state;
  Object.defineProperty(window, 'visualViewport', {configurable: true, get: function () { return viewport; }});
})();
"#;

/// With the Tools menu open, moves the fake visual viewport through a keyboard opening, the page scrolled under
/// it, a pinch zoom and back, and after each says where the panel, its head, the composer and the menu are.
const VIEWPORT_MOVES: &str = r#"
var state = window.__viewport;
var panel = document.querySelector('[data-ask-panel]');
function place() {
  var sheet = panel.getBoundingClientRect();
  var menu = document.querySelector('[data-ask-tools-menu]').getBoundingClientRect();
  return {fake: window.visualViewport.height === state.height, height: state.height, offsetTop: state.offsetTop,
    panelTop: Math.round(sheet.top), panelBottom: Math.round(sheet.bottom),
    headBottom: Math.round(panel.querySelector('.ask-head').getBoundingClientRect().bottom),
    composerTop: Math.round(panel.querySelector('[data-ask-composer]').getBoundingClientRect().top),
    composerBottom: Math.round(panel.querySelector('[data-ask-composer]').getBoundingClientRect().bottom),
    menuTop: Math.round(menu.top), menuBottom: Math.round(menu.bottom), viewport: innerHeight};
}
function move(change, event) {
  Object.keys(change).forEach(function (key) { state[key] = change[key]; });
  window.visualViewport.dispatchEvent(new Event(event));
  return place();
}
return {
  keyboard: move({height: 460}, 'resize'),
  scrolled: move({offsetTop: 120}, 'scroll'),
  zoomed: move({scale: 2, height: 422, offsetTop: 0}, 'resize'),
  back: move({scale: 1, height: 460, offsetTop: 0}, 'resize')
};
"#;

#[test]
fn on_a_phone_the_panel_follows_the_visual_viewport_and_the_open_menu_stays_between_the_head_and_the_composer(
) {
    let Some(result) = open(
        PHONE,
        vec![read(long_chat())],
        vec![
            json!({"click": "[data-ask-tools-button]"}),
            json!({"wait": "[data-ask-tools-menu] [data-ask-tool=propose_mcp_sync]"}),
            json!({"eval": "moves", "js": VIEWPORT_MOVES}),
        ],
        FAKE_VIEWPORT,
    ) else {
        return;
    };
    let moves = eval(&result, "moves");
    for state in ["keyboard", "scrolled", "back"] {
        let at = &moves[state];
        assert_eq!(
            at["fake"], true,
            "the page reads the test's visual viewport ({state}): {moves}"
        );
        let top = at["offsetTop"].as_i64().unwrap();
        let bottom = top + at["height"].as_i64().unwrap();
        assert_eq!(
            at["panelTop"].as_i64(),
            Some(top),
            "the panel starts where the screen shows ({state}): {moves}"
        );
        assert_eq!(
            at["panelBottom"].as_i64(),
            Some(bottom),
            "the panel ends above the keyboard ({state}): {moves}"
        );
        assert!(
            (at["composerBottom"].as_i64().unwrap() - bottom).abs() <= 1,
            "the composer stays at the panel's bottom ({state}): {moves}"
        );
        assert!(
            at["menuTop"].as_i64() >= at["headBottom"].as_i64()
                && at["menuBottom"].as_i64() <= at["composerTop"].as_i64(),
            "the open menu stays between the head and the composer ({state}): {moves}"
        );
    }
    let zoomed = &moves["zoomed"];
    assert_eq!(
        zoomed["panelTop"].as_i64(),
        Some(0),
        "a zoomed page's panel fills the window: {moves}"
    );
    assert_eq!(
        zoomed["panelBottom"], zoomed["viewport"],
        "a zoomed page's panel fills the window: {moves}"
    );
    assert!(
        zoomed["menuTop"].as_i64() >= zoomed["headBottom"].as_i64()
            && zoomed["menuBottom"].as_i64() <= zoomed["composerTop"].as_i64(),
        "the open menu stays between the head and the composer while zoomed: {moves}"
    );
}

#[test]
fn test_acceptance_the_composer_stays_at_the_bottom_menus_fit_above_it_and_new_cards_are_seen() {
    let Some(pinned) = open(
        PHONE,
        vec![read(long_chat())],
        vec![json!({"eval": "place", "js": PINNED})],
        "",
    ) else {
        return;
    };
    assert_pinned(eval(&pinned, "place"), PHONE);
    let Some(fit) = tools_menu(PHONE) else {
        return;
    };
    assert_fits(&fit, "the Tools menu", PHONE);
    let mut after = long_chat();
    after.push(queue_card());
    let Some(ran) = open(
        PHONE,
        vec![read(long_chat()), read(after)],
        vec![
            json!({"click": "[data-ask-tools-button]"}),
            json!({"click": "[data-ask-tool=queue_list]"}),
            json!({"wait": "[data-ask-tool-card=queue_list]"}),
            json!({"eval": "card", "js": card_place("[data-ask-tool-card]")}),
        ],
        "",
    ) else {
        return;
    };
    assert_card_seen(eval(&ran, "card"), "the tool card", PHONE);
}
