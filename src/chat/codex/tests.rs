use super::{Action, Driver, Event, Kind, Wire};
use crate::chat::{PlanItem, Prompt, PromptPart, Protocol, WorkState};
use crate::chat::prompt::mixed_fixture;
use crate::quota::{Reading, Window, WindowKind};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn full_access_is_negotiated_at_thread_start_and_checked_before_ready() {
    for (full, effective, ready) in [(false, false, true), (true, true, true), (true, false, false)] {
        let mut d = Driver::new(full, Path::new("."));
        let (mut io, _events) = Wire::test();
        d.start(&mut io);
        let init = io.test_frames().pop().unwrap();
        assert_eq!(init["params"]["capabilities"]["requiredHumanApproval"], true);
        d.frame(json!({"id":init["id"],"result":{}}), &mut io);
        let open = io.test_frames().pop().unwrap();
        let mut expected = json!({"cwd":".","approvalsReviewer":"user"});
        if full {
            expected["approvalPolicy"] = json!("never");
            expected["sandbox"] = json!("danger-full-access");
        }
        assert_eq!(open["method"], "thread/start");
        assert_eq!(open["params"], expected);
        d.frame(json!({"id":open["id"],"result":{
            "thread":{"id":"thread"},
            "approvalPolicy":if effective {"never"} else {"on-request"},
            "sandbox":{"type":if effective {"dangerFullAccess"} else {"workspaceWrite"}}
        }}), &mut io);
        assert_eq!(io.ready, ready);
        assert_eq!(io.closed, !ready);
        if ready {
            assert_eq!(io.session_id(), Some("thread"));
            io.test_frames();
            d.action(Action::Send("test".into()), &mut io);
            let turn = io.test_frames().pop().unwrap();
            assert_eq!(turn["params"]["approvalPolicy"], if effective { "never" } else { "on-request" });
            assert!(turn["params"].get("sandboxPolicy").is_none(), "inherit the thread sandbox");
        }
    }
}

#[test]
fn resume_restores_the_exact_thread_and_access_policy_for_the_next_turn() {
    let mut d = Driver::new(true, Path::new("."));
    let (mut io, _events) = Wire::test();
    io.session_id.set("saved".into()).unwrap();
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(json!({"id":init["id"],"result":{}}), &mut io);
    let resume = io.test_frames().pop().unwrap();
    assert_eq!(resume["method"], "thread/resume");
    assert_eq!(resume["params"], json!({"threadId":"saved","cwd":".","approvalsReviewer":"user",
        "approvalPolicy":"never","sandbox":"danger-full-access","excludeTurns":true}));
    d.frame(json!({"id":resume["id"],"result":{
        "thread":{"id":"saved","sessionId":"tree-root"},
        "approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}
    }}), &mut io);
    assert!(io.ready);
    io.test_frames();
    d.action(Action::Send("continue".into()), &mut io);
    let turn = io.test_frames().pop().unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["threadId"], "saved");
}

#[test]
fn rejected_or_misdirected_resume_never_starts_a_fresh_thread() {
    for mut reply in [json!({"error":{"message":"missing"}}), json!({"result":{"thread":{"id":"other"}}})] {
        let mut d = Driver::new(false, Path::new("."));
        let (mut io, events) = Wire::test();
        io.session_id.set("saved".into()).unwrap();
        d.start(&mut io);
        let init = io.test_frames().pop().unwrap();
        d.frame(json!({"id":init["id"],"result":{}}), &mut io);
        let resume = io.test_frames().pop().unwrap();
        assert_eq!(resume["method"], "thread/resume");
        reply["id"] = resume["id"].clone();
        d.frame(reply, &mut io);
        assert!(matches!(events.try_recv(), Ok(Event::Closed(_))));
        assert!(!io.ready && io.test_frames().is_empty());
        assert_eq!(io.session_id(), Some("saved"));
    }
}

#[test]
fn cumulative_file_changes_append_only_new_bytes_and_reconcile_final_paths() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    for source in ["fir", "first\n+", "first\n+"] {
        d.frame(json!({"method":"item/fileChange/patchUpdated","params":{"itemId":"edit",
            "changes":[{"path":"mod.rs","kind":{"type":"add"},"diff":source}]}}), &mut io);
    }
    d.frame(json!({"method":"item/fileChange/outputDelta","params":{"itemId":"edit","delta":"checking files"}}), &mut io);
    d.frame(json!({"method":"item/completed","params":{"item":{"type":"fileChange","id":"edit","status":"failed",
        "changes":[{"path":"mod.rs","kind":{"type":"add"},"diff":"first\n++"},
        {"path":"old.rs","kind":{"type":"delete"},"diff":"@@literal\n-old"}]}}}), &mut io);
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let [Event::Code { key: a, text: first, append: false, done: false, .. },
        Event::Code { key: b, text: extension, append: true, done: false, .. },
        Event::Text { kind: Kind::Tool, text: output, append: true, .. },
        Event::Code { key: c, text: last, append: true, done: true, .. },
        Event::Code { path: Some(path), text: removed, append: false, done: true, .. },
        Event::Text { text: status, .. }] = events.as_slice() else { panic!("unexpected updates: {events:?}"); };
    assert_eq!((a, b), (b, c));
    assert_eq!(first, "+fir");
    assert_eq!(extension, "st\n++");
    assert_eq!(last, "+");
    assert_eq!(path, "old.rs");
    assert_eq!(removed, "-@@literal\n--old");
    assert_eq!(output, "checking files");
    assert!(status.contains("failed") && !status.contains("@@literal"));
}

#[test]
fn reasoning_completion_closes_the_stream_even_when_final_text_is_omitted() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.frame(json!({"method":"item/reasoning/summaryTextDelta","params":{"itemId":"r","summaryIndex":0,"delta":"first"}}), &mut io);
    d.frame(json!({"method":"item/reasoning/summaryPartAdded","params":{"itemId":"r","summaryIndex":1}}), &mut io);
    d.frame(json!({"method":"item/reasoning/summaryTextDelta","params":{"itemId":"r","summaryIndex":1,"delta":"second"}}), &mut io);
    d.frame(json!({"method":"item/completed","params":{"item":{"type":"reasoning","id":"r","summary":[],"content":[]}}}), &mut io);
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let [Event::Text { key: a, append: true, .. }, Event::EndThought(end_a),
        Event::Text { key: b, append: true, .. }, Event::EndThought(end_b)] = events.as_slice()
        else { panic!("unexpected reasoning events: {events:?}"); };
    assert_eq!(a, end_a);
    assert_eq!(b, end_b);
    assert_ne!(a, b);
}

#[test]
fn inline_images_follow_the_selected_model_across_catalog_pages_and_switches() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    let requests = open_thread(&mut d, &mut io, "vision");
    let list = requests.iter().find(|f| f["method"] == "model/list").unwrap();
    let support = || std::iter::from_fn(|| events.try_recv().ok()).filter_map(|e| match e {
        Event::ImageSupport(value) => Some(value),
        _ => None,
    }).last();

    assert_ne!(support(), Some(true));
    d.action(Action::Send(mixed_fixture()), &mut io);
    assert!(io.test_frames().is_empty(), "do not assume image support before discovery");
    d.frame(json!({"id":list["id"],"result":{"data":[
        {"model":"text-only","inputModalities":["text"]}, {"model":"legacy"}
    ],"nextCursor":"next"}}), &mut io);
    let next = io.test_frames().pop().unwrap();
    assert_eq!(next["method"], "model/list");
    assert_eq!(next["params"]["cursor"], "next");
    assert_ne!(support(), Some(true), "the discovered models are not selected");
    d.frame(json!({"id":next["id"],"result":{"data":[
        {"model":"vision","inputModalities":["text","image"]}
    ],"nextCursor":null}}), &mut io);
    assert_eq!(support(), Some(true));

    d.action(set("model", "text-only"), &mut io);
    assert_eq!(support(), Some(false));
    d.action(Action::Send(mixed_fixture()), &mut io);
    assert!(io.test_frames().is_empty(), "never drop the image and send only its caption");
    let rejected: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(rejected.iter().any(|e| matches!(e, Event::Text { kind: Kind::Error, .. })));
    assert!(rejected.iter().any(|e| matches!(e, Event::Busy(false))));

    d.action(set("model", "legacy"), &mut io);
    assert_eq!(support(), Some(true), "the schema defaults a missing field to text and image");
    d.action(Action::Send(mixed_fixture()), &mut io);
    assert_eq!(io.test_frames()[0]["params"]["input"], json!([
        {"type":"text","text":"before","text_elements":[]},
        {"type":"image","url":"data:image/png;base64,+/8="},
        {"type":"text","text":"after","text_elements":[]}
    ]));
}

#[test]
fn unlisted_model_can_send_text_but_not_images_after_discovery() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    let requests = open_thread(&mut d, &mut io, "custom");
    let list = requests.iter().find(|f| f["method"] == "model/list").unwrap();
    d.frame(json!({"id":list["id"],"result":{"data":[
        {"model":"vision","inputModalities":["text","image"]}
    ],"nextCursor":null}}), &mut io);
    assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|e| matches!(e, Event::ImageSupport(true))));
    d.action(Action::Send(mixed_fixture()), &mut io);
    assert!(io.test_frames().is_empty());
    d.action(Action::Send("text".into()), &mut io);
    let turn = io.test_frames().pop().unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["model"], "custom");
    assert_eq!(turn["params"]["input"][0]["text"], "text");
}

fn open_thread(d: &mut Driver, io: &mut Wire, model: &str) -> Vec<Value> {
    d.start(io);
    let init = io.test_frames().pop().unwrap();
    d.frame(json!({"id":init["id"],"result":{}}), io);
    let thread = io.test_frames().pop().unwrap();
    d.frame(json!({"id":thread["id"],"result":{"thread":{"id":"thread"},"model":model}}), io);
    assert!(io.ready);
    io.test_frames()
}

fn open_for_skills(d: &mut Driver, io: &mut Wire) -> Value {
    let requests = open_thread(d, io, "vision");
    let models = requests.iter().find(|f| f["method"] == "model/list").unwrap();
    d.frame(json!({"id":models["id"],"result":{"data":[
        {"model":"vision","inputModalities":["text","image"]}
    ]}}), io);
    requests.into_iter().find(|f| f["method"] == "skills/list").unwrap()
}

#[test]
fn skill_discovery_through_turn_start_preserves_user_input_and_resolves_only_unique_enabled_paths() {
    let mut d = Driver::new(false, Path::new("project"));
    let (mut io, events) = Wire::test();
    let list = open_for_skills(&mut d, &mut io);
    assert_eq!(list["params"]["cwds"], json!(["project"]));
    let path = "C:/project/.agents/skills/check/SKILL.md";
    let check = json!({"name":"check","path":path,"enabled":true,"interface":{"shortDescription":"Run checks"}});
    d.frame(json!({"id":list["id"],"result":{"data":[
        {"cwd":"elsewhere","skills":[{"name":"foreign","enabled":true,"path":"elsewhere/SKILL.md"}]},
        {"cwd":"project","skills":[check, check,
            {"name":"check","path":"ignored/SKILL.md","enabled":false},
            {"name":"hidden","path":"hidden/SKILL.md","enabled":false},
            {"name":"ambiguous","path":"user/SKILL.md","enabled":true},
            {"name":"ambiguous","path":"repo/SKILL.md","enabled":true},
            {"name":"no-path","enabled":true}
        ]}
    ]}}), &mut io);
    let commands = std::iter::from_fn(|| events.try_recv().ok()).find_map(|e| match e {
        Event::Commands(commands) => Some(commands), _ => None,
    }).unwrap();
    let [command] = commands.as_slice() else { panic!("unexpected skill choices: {commands:?}") };
    assert_eq!((&*command.name, &*command.description, &*command.invocation), ("check", "Run checks", "$check"));
    let mut prompt = mixed_fixture();
    // Plain page context is preserved as text, including names of installed skills.
    prompt.parts[0] = PromptPart::Text("Elemento: button $check".into());
    assert!(d.turn_input(prompt.clone()).as_array().unwrap().iter().all(|block| block["type"] != "skill"));
    prompt.parts[2] = PromptPart::Text(format!("please use {} then {} again", command.invocation, command.invocation));
    prompt.selected_skills.push(command.name.clone());
    d.action(Action::Send(prompt), &mut io);
    let turn = io.test_frames().pop().unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["input"], json!([
        {"type":"text","text":"Elemento: button $check","text_elements":[]},
        {"type":"image","url":"data:image/png;base64,+/8="},
        {"type":"text","text":"please use $check then $check again","text_elements":[]},
        {"type":"skill","name":"check","path":path}
    ]));
}

#[test]
fn invalidation_discards_stale_lists_and_a_failed_refresh_cannot_bind_an_old_path() {
    let mut d = Driver::new(false, Path::new("project"));
    let (mut io, events) = Wire::test();
    let initial = open_for_skills(&mut d, &mut io);
    let change = || json!({"method":"skills/changed","params":{}});
    let list = |id: &Value, name: &str| json!({"id":id,"result":{"data":[
        {"cwd":"project","skills":[{"name":name,"path":"skills/SKILL.md","enabled":true}]}
    ]}});
    d.frame(change(), &mut io);
    d.frame(change(), &mut io);
    d.frame(list(&initial["id"], "obsolete"), &mut io);
    let mut requests = io.test_frames();
    assert_eq!(requests.len(), 1);
    let refresh = requests.pop().unwrap();
    assert_eq!(refresh["params"], json!({"cwds":["project"],"forceReload":true}));
    d.frame(list(&refresh["id"], "check"), &mut io);
    d.frame(change(), &mut io);
    let failure = io.test_frames().pop().unwrap();
    d.frame(json!({"id":failure["id"],"error":{"code":-32601,"message":"Method not found"}}), &mut io);
    let snapshots: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).filter_map(|e| match e {
        Event::Commands(commands) => Some(commands.into_iter().map(|c| c.name).collect::<Vec<_>>()),
        Event::Closed(reason) => panic!("optional skills closed the session: {reason}"),
        _ => None,
    }).collect();
    assert_eq!(snapshots.first().unwrap(), &["check"]);
    assert!(snapshots.last().unwrap().is_empty());
    let mut prompt = Prompt::from("$check now");
    prompt.selected_skills.push("check".into());
    d.action(Action::Send(prompt), &mut io);
    let turn = io.test_frames().pop().unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["input"], json!([{"type":"text","text":"$check now","text_elements":[]}]));
}

#[test]
fn a_draft_is_accepted_once_on_the_first_real_turn_and_not_before() {
    for notice_first in [true, false] {
        let mut d = Driver::new(false, Path::new("."));
        let (mut io, rx) = Wire::test();
        open_thread(&mut d, &mut io, "model");
        let drain = || std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        drain();
        d.action(Action::Send("keep my draft".into()), &mut io);
        let start = io.test_frames().pop().unwrap();
        d.frame(json!({"method":"turn/started","params":{"threadId":"other","turn":{"id":"foreign"}}}), &mut io);
        d.frame(json!({"method":"turn/started","params":{"threadId":"thread","turn":{"id":""}}}), &mut io);
        assert!(drain().is_empty());
        d.frame(json!({"method":"error","params":{"threadId":"thread","error":{"message":"diagnostic without a turn"},"willRetry":false}}), &mut io);
        assert!(matches!(drain().as_slice(), [Event::Text { kind: Kind::Error, .. }]));
        let notice = json!({"method":"turn/started","params":{"threadId":"thread","turn":{"id":"valid"}}});
        let reply = json!({"id":start["id"],"result":{"turn":{"id":"valid"}}});
        let (first, second) = if notice_first { (notice, reply) } else { (reply, notice) };
        d.frame(first, &mut io);
        assert!(matches!(drain().as_slice(), [Event::SendAccepted, Event::Busy(true)]));
        d.frame(second, &mut io);
        assert!(drain().is_empty());
    }
}

#[test]
fn a_rejected_turn_or_broken_pipe_never_commits_the_draft() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, rx) = Wire::test();
    open_thread(&mut d, &mut io, "model");
    for mut rejection in [json!({"error":{"message":"invalid prompt"}}), json!({"result":{"turn":{}}})] {
        d.action(Action::Send("retry".into()), &mut io);
        rejection["id"] = io.test_frames().pop().unwrap()["id"].clone();
        d.frame(rejection, &mut io);
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(events.iter().any(|e| matches!(e, Event::SendRejected)));
        assert!(!events.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
    }
    let (tx, rx) = async_channel::unbounded();
    let mut broken = Wire::new(std::io::Cursor::new([0_u8; 1]), tx, Default::default());
    d.action(Action::Send("not written".into()), &mut broken);
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(events.iter().any(|e| matches!(e, Event::SendRejected)));
    assert!(!events.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
}

#[test]
fn binary_tool_content_preserves_text_and_metadata_but_not_payloads() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, rx) = Wire::test();
    let payload = "AAAABBBBCCCC";
    for item in [
        json!({"type":"mcpToolCall","id":"m","tool":"read","result":{"content":[
            {"type":"text","text":"metadata kept"},{"type":"image","mimeType":"image/png","data":payload},
            {"type":"audio","mimeType":"audio/wav","data":payload},
            {"type":"resource","resource":{"uri":"file:///photo","mimeType":"image/png","blob":payload}}],
            "structuredContent":{"caption":"structured metadata"}}}),
        json!({"type":"dynamicToolCall","id":"d","tool":"read","contentItems":[
            {"type":"inputText","text":"metadata kept"},
            {"type":"inputImage","imageUrl":format!("data:image/png;base64,{payload}")}]}),
    ] {
        let id = item["id"].as_str().unwrap();
        d.frame(json!({"method":"item/completed","params":{"item":item}}), &mut io);
        let Event::Text { kind: Kind::Tool, text, .. } = rx.try_recv().unwrap() else { panic!("missing tool transcript") };
        assert!(text.contains("metadata kept") && text.contains("image/png"));
        assert!(!text.contains(payload));
        if id == "m" {
            assert!(text.contains("file:///photo") && text.contains("audio/wav") && text.contains("structured metadata"));
        }
    }
}

#[test]
fn cancellation_before_acknowledgement_preserves_the_thread_for_the_next_turn() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, _events) = Wire::test();
    d.thread = "conversation".into();
    d.action(Action::Send("first".into()), &mut io);
    let start = io.test_frames().remove(0);
    d.action(Action::Cancel, &mut io);
    assert!(io.test_frames().is_empty());
    d.frame(
        json!({"id":start["id"],"result":{"turn":{"id":"turn1"}}}),
        &mut io,
    );
    let interrupt = io.test_frames().remove(0);
    assert_eq!(interrupt["method"], "turn/interrupt");
    assert_eq!(
        interrupt["params"],
        json!({"threadId":"conversation","turnId":"turn1"})
    );
    d.frame(json!({"method":"turn/completed","params":{"threadId":"conversation","turn":{"id":"turn1","status":"interrupted"}}}),&mut io);
    d.action(Action::Send("second".into()), &mut io);
    let next = io.test_frames().remove(0);
    assert_eq!(next["method"], "turn/start");
    assert_eq!(next["params"]["threadId"], "conversation");
    assert_eq!(next["params"]["input"][0]["text"], "second");
}

#[test]
fn rejected_interrupt_can_be_retried_without_releasing_a_later_turns_cancel() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    open_thread(&mut d, &mut io, "model");
    let cancel_turn = |d: &mut Driver, io: &mut Wire, turn: &str| {
        d.action(Action::Send("test".into()), io);
        let start = io.test_frames().pop().unwrap();
        d.frame(json!({"id":start["id"],"result":{"turn":{"id":turn}}}), io);
        d.action(Action::Cancel, io);
        let request = io.test_frames().pop().unwrap();
        assert_eq!(request["method"], "turn/interrupt");
        assert_eq!(request["params"], json!({"threadId":"thread","turnId":turn}));
        request
    };
    let reject = |request: &Value| json!({"id":request["id"],"error":{"code":-32000,"message":"rejected"}});
    let old = cancel_turn(&mut d, &mut io, "old");
    d.frame(json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"old","status":"interrupted"}}}), &mut io);
    let current = cancel_turn(&mut d, &mut io, "current");
    d.frame(reject(&old), &mut io);
    assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|e| matches!(e, Event::InterruptRejected)));
    d.action(Action::Cancel, &mut io);
    assert!(io.test_frames().is_empty(), "the current interrupt is still pending");

    d.frame(reject(&current), &mut io);
    let result: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(result.iter().any(|e| matches!(e, Event::Text { kind: Kind::Error, text, .. } if text.contains("rejected"))));
    assert!(result.iter().any(|e| matches!(e, Event::InterruptRejected)));
    assert!(!result.iter().any(|e| matches!(e, Event::Busy(false))));
    d.action(Action::Cancel, &mut io);
    let retry = io.test_frames().pop().unwrap();
    assert_eq!(retry["method"], "turn/interrupt");
    assert_eq!(retry["params"], current["params"]);
    assert_ne!(retry["id"], current["id"]);
}

#[test]
fn only_the_final_agent_item_in_a_successfully_completed_turn_is_copyable() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.thread = "current".into();
    let start = |id: &str| json!({"method":"turn/started","params":{"threadId":"current","turn":{"id":id}}});
    let end = |id: &str, status: &str| json!({"method":"turn/completed","params":{"threadId":"current","turn":{"id":id,"status":status}}});
    let item = |turn: &str, id: &str, phase: &str| json!({"method":"item/completed","params":{
        "threadId":"current","turnId":turn,"item":{"type":"agentMessage","id":id,"text":id,"phase":phase}
    }});
    for (turn, status, cancel, expected) in [
        ("commentary", "completed", false, None),
        ("success", "completed", false, Some("answer")),
        ("failure", "failed", false, None),
        ("cancelled", "completed", true, None),
    ] {
        d.frame(start(turn), &mut io);
        if turn != "commentary" {
            d.frame(item(turn, "answer", "final_answer"), &mut io);
        }
        d.frame(item(turn, "preface", "commentary"), &mut io);
        d.frame(item("old", "stale", "final_answer"), &mut io);
        d.frame(end("old", "completed"), &mut io);
        if cancel {
            d.action(Action::Cancel, &mut io);
        }
        d.frame(end(turn, status), &mut io);
        d.frame(end(turn, status), &mut io);
        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let answers: Vec<_> = events.iter().filter_map(|e| match e {
            Event::FinalAnswer(key) => Some(key.as_str()),
            _ => None,
        }).collect();
        assert_eq!(answers.as_slice(), expected.as_slice());
        assert_eq!(events.iter().filter(|e| matches!(e, Event::TurnFinished)).count(),
            usize::from(!cancel && status == "completed"));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::TurnFailed)).count(),
            usize::from(!cancel && status == "failed"));
        assert!(matches!(events.last(), Some(Event::Busy(false))));
    }
}

#[test]
fn command_approval_requires_an_offered_choice_and_preserves_rpc_id_type() {
    let mut d = Driver::new(true, Path::new("."));
    let (mut io, events) = Wire::test();
    d.frame(json!({"method":"item/commandExecution/requestApproval","id":"7","params":{"command":"echo hello","availableDecisions":["decline","cancel"]}}),&mut io);
    let Event::Ask { id, choices, .. } = events.try_recv().unwrap() else {
        panic!("expected approval prompt")
    };
    assert!(!choices.iter().any(|choice| choice.id == "accept"));
    d.action(
        Action::Reply {
            id: id.clone(),
            choice: "accept".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
    d.action(
        Action::Reply {
            id,
            choice: "decline".into(),
        },
        &mut io,
    );
    assert_eq!(
        io.test_frames(),
        vec![json!({"id":"7","result":{"decision":"decline"}})]
    );
}

#[test]
fn session_decisions_follow_native_scope_and_cannot_be_replayed_on_a_reused_rpc_id() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    let mut stale = String::new();
    for (method, params, offered) in [
        ("item/commandExecution/requestApproval", json!({"command":"pwd"}), false),
        ("item/commandExecution/requestApproval", json!({"command":"pwd","availableDecisions":["decline"]}), false),
        ("item/commandExecution/requestApproval", json!({"availableDecisions":["decline","acceptForSession"]}), false),
        ("item/commandExecution/requestApproval", json!({"command":"pwd","availableDecisions":["acceptForSession"]}), true),
        ("item/commandExecution/requestApproval", json!({"networkApprovalContext":{"host":"example.org","protocol":"https"}}), true),
        ("item/fileChange/requestApproval", json!({"grantRoot":"C:/project/docs"}), true),
        ("item/fileChange/requestApproval", json!({"grantRoot":"C:/project/docs","availableDecisions":["accept"]}), false),
    ] {
        d.frame(json!({"method":method,"id":7,"params":params}), &mut io);
        let (id, title, choices) = std::iter::from_fn(|| events.try_recv().ok()).find_map(|e| match e {
            Event::Ask { id, title, choices } => Some((id, title, choices)),
            _ => None,
        }).unwrap();
        assert_eq!(choices.iter().any(|c| c.id == "acceptForSession"), offered);
        if let Some(scope) = params["grantRoot"].as_str().or(params["networkApprovalContext"]["host"].as_str()) {
            assert!(title.contains(scope));
        }
        d.action(Action::Reply { id: stale, choice: "acceptForSession".into() }, &mut io);
        assert!(io.test_frames().is_empty());
        d.action(Action::Reply { id: id.clone(), choice: "acceptForSession".into() }, &mut io);
        if offered {
            assert_eq!(io.test_frames(), [json!({"id":7,"result":{"decision":"acceptForSession"}})]);
        } else {
            assert!(io.test_frames().is_empty());
            d.frame(json!({"method":"serverRequest/resolved","params":{"requestId":7}}), &mut io);
            while events.try_recv().is_ok() {}
        }
        stale = id;
    }
}

#[test]
fn permission_profile_grants_exact_requested_rights_for_selected_native_lifetime() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    let fs = json!({"read":["C:/project/docs"],"write":null});
    for (decision, scope) in [("session","session"), ("grant","turn")] {
        d.frame(json!({"method":"item/permissions/requestApproval","id":8,"params":{
            "permissions":{"network":null,"fileSystem":fs}
        }}), &mut io);
        let Event::Ask { id, title, choices } = events.try_recv().unwrap() else { panic!() };
        assert!(title.contains("C:/project/docs") && choices.iter().any(|c| c.id == decision));
        d.action(Action::Reply { id, choice: decision.into() }, &mut io);
        assert_eq!(io.test_frames(), [json!({"id":8,"result":{"permissions":{"fileSystem":fs},"scope":scope}})]);
    }
    d.frame(json!({"method":"item/permissions/requestApproval","id":8,"params":{
        "permissions":{"network":{"enabled":true},"unknownRestriction":"local only"}
    }}), &mut io);
    let Event::Ask { id, choices, .. } = events.try_recv().unwrap() else { panic!() };
    assert!(choices.iter().all(|c| c.id == "deny"));
    d.action(Action::Reply { id: id.clone(), choice: "session".into() }, &mut io);
    assert!(io.test_frames().is_empty());
    d.action(Action::Reply { id, choice: "deny".into() }, &mut io);
    assert_eq!(io.test_frames(), [json!({"id":8,"result":{"permissions":{},"scope":"turn"}})]);
}

#[test]
fn questions_wait_for_all_answers_before_replying() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.frame(json!({"method":"item/tool/requestUserInput","id":42,"params":{"questions":[{"id":"color","question":"Color?","options":[{"label":"Red"}]},{"id":"name","question":"Name?"}]}}),&mut io);
    let Event::Ask { id, .. } = events.try_recv().unwrap() else {
        panic!("expected first question")
    };
    d.action(
        Action::Reply {
            id: id.clone(),
            choice: "Red".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
    let Event::Ask { title, choices, .. } = events.try_recv().unwrap() else {
        panic!("expected next question")
    };
    assert!(title.contains("Name?"));
    assert!(choices.is_empty());
    d.action(
        Action::Reply {
            id,
            choice: "Phoenix".into(),
        },
        &mut io,
    );
    assert_eq!(
        io.test_frames(),
        vec![
            json!({"id":42,"result":{"answers":{"color":{"answers":["Red"]},"name":{"answers":["Phoenix"]}}}})
        ]
    );
}

fn set(key: &str, value: &str) -> Action {
    Action::Set { key: key.into(), value: value.into() }
}

fn speed_session(d: &mut Driver, io: &mut Wire, version: &str, model: &str, tier: &str, features: Value) {
    d.start(io);
    let init = io.test_frames().pop().unwrap();
    d.frame(json!({"id":init["id"],"result":{"userAgent":format!("phoenix_ide/{version} (Windows)")}}), io);
    let thread = io.test_frames().pop().unwrap();
    d.frame(json!({"id":thread["id"],"result":{"thread":{"id":"session"},"model":model,"serviceTier":tier}}), io);
    let requests = io.test_frames();
    let list = requests.iter().find(|f| f["method"] == "model/list").unwrap();
    d.frame(json!({"id":list["id"],"result":{"data":[
        {"model":"first","defaultReasoningEffort":"high","supportedReasoningEfforts":[{"reasoningEffort":"high"}],
         "serviceTiers":[{"id":"priority","name":"Fast"},{"id":"flex","name":"Flex"}],"defaultServiceTier":"priority"},
        {"model":"second","defaultReasoningEffort":"low","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"medium"}]},
        {"model":"legacy","additionalSpeedTiers":["fast"]},
        {"model":"other","serviceTiers":[{"id":"flex","name":"Flex"},{"id":"ultrafast","name":"Ultra Fast"}],"additionalSpeedTiers":["fast"]}
    ]}}), io);
    if let Some(flags) = requests.iter().find(|f| f["method"] == "experimentalFeature/list") {
        assert_eq!(flags["params"]["threadId"], "session");
        d.frame(json!({"id":flags["id"],"result":features}), io);
    }
}

fn next_turn(d: &mut Driver, io: &mut Wire) -> Value {
    d.action(Action::Send("test".into()), io);
    let frame = io.test_frames().pop().unwrap();
    assert_eq!(frame["method"], "turn/start");
    assert!(frame["params"].get("serviceTier").is_none(), "never change the saved thread tier");
    d.frame(json!({"id":frame["id"],"result":{"turn":{"id":"turn"}}}), io);
    d.frame(json!({"method":"turn/completed","params":{"turn":{"id":"turn","status":"completed"}}}), io);
    frame["params"].clone()
}

fn fast_value(d: &Driver) -> Option<String> {
    d.settings().into_iter().find(|option| option.key == "fastMode").map(|option| option.value)
}

#[test]
fn fast_is_opt_in_and_repeats_only_the_turn_local_override() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, _events) = Wire::test();
    speed_session(&mut d, &mut io, "0.174.0", "first", "", json!({"data":[{"name":"fast_mode","enabled":true}]}));
    assert_eq!(fast_value(&d).as_deref(), Some("off"));
    d.action(set("fastMode", "priority"), &mut io);
    assert!(next_turn(&mut d, &mut io).get("serviceTierForTurn").is_none());
    d.action(set("fastMode", "on"), &mut io);
    assert_eq!(fast_value(&d).as_deref(), Some("on"));
    for _ in 0..2 {
        let turn = next_turn(&mut d, &mut io);
        assert_eq!(turn["serviceTierForTurn"], "priority");
        assert_eq!(turn["effort"], "high");
    }
    d.action(set("fastMode", "off"), &mut io);
    assert_eq!(next_turn(&mut d, &mut io)["serviceTierForTurn"], "default");
    d.action(set("tier", "flex"), &mut io);
    assert_eq!(fast_value(&d).as_deref(), Some("off"));
    assert_eq!(next_turn(&mut d, &mut io)["serviceTierForTurn"], "flex");
    d.action(set("tier", ""), &mut io);
    assert!(next_turn(&mut d, &mut io).get("serviceTierForTurn").is_none());
}

#[test]
fn fast_requires_a_supported_server_enabled_feature_and_matching_model() {
    for (version, model, enabled) in [
        ("0.150.0", "first", true), ("unknown", "first", true), ("0.174.0", "first", false),
        ("0.174.0", "unlisted-fallback", true), ("0.174.0", "other", true),
    ] {
        let mut d = Driver::new(false, Path::new("."));
        let (mut io, _events) = Wire::test();
        speed_session(&mut d, &mut io, version, model, "", json!({"data":[{"name":"fast_mode","enabled":enabled}]}));
        assert_eq!(fast_value(&d), None);
        d.action(set("fastMode", "on"), &mut io);
        d.action(set("tier", "priority"), &mut io);
        assert!(next_turn(&mut d, &mut io).get("serviceTierForTurn").is_none());
    }
}

#[test]
fn inherited_fast_can_be_disabled_without_changing_the_native_default() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, _events) = Wire::test();
    speed_session(&mut d, &mut io, "0.151.0", "legacy", "priority", json!({"data":[{"name":"fast_mode","enabled":true}]}));
    assert_eq!(fast_value(&d).as_deref(), Some("on"));
    assert!(next_turn(&mut d, &mut io).get("serviceTierForTurn").is_none());
    d.action(set("fastMode", "off"), &mut io);
    assert_eq!(fast_value(&d).as_deref(), Some("off"));
    assert_eq!(next_turn(&mut d, &mut io)["serviceTierForTurn"], "default");
    d.action(set("fastMode", "on"), &mut io);
    assert_eq!(next_turn(&mut d, &mut io)["serviceTierForTurn"], "priority");
}

#[test]
fn model_switch_clears_unavailable_tier_and_uses_supported_reasoning() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, _events) = Wire::test();
    speed_session(&mut d, &mut io, "0.174.0", "first", "", json!({"data":[{"name":"fast_mode","enabled":true}]}));
    d.action(set("tier", "priority"), &mut io);
    d.action(set("summary", "detailed"), &mut io);
    d.action(Action::Send("first".into()), &mut io);
    let first = io.test_frames().remove(0);
    assert_eq!(first["params"]["serviceTierForTurn"], "priority");
    d.frame(
        json!({"id":first["id"],"result":{"turn":{"id":"1"}}}),
        &mut io,
    );
    d.frame(
        json!({"method":"turn/completed","params":{"turn":{"id":"1"}}}),
        &mut io,
    );
    d.action(set("model", "second"), &mut io);
    assert!(fast_value(&d).is_none());
    d.action(set("fastMode", "on"), &mut io);
    d.action(set("effort", "high"), &mut io);
    assert_eq!(d.effort, "low");
    d.action(set("effort", "medium"), &mut io);
    d.action(set("schema", r#"{"type":"object"}"#), &mut io);
    d.action(Action::Send("second".into()), &mut io);
    let second = io.test_frames().remove(0);
    let params = &second["params"];
    assert_eq!(params["model"], "second");
    assert_eq!(params["effort"], "medium");
    assert_eq!(params["summary"], "detailed");
    assert_eq!(params["outputSchema"], json!({"type":"object"}));
    assert!(params.get("serviceTierForTurn").is_none());
}

#[test]
fn streamed_command_is_reconciled_with_final_output_and_usage_is_thread_scoped() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.thread = "current".into();
    d.frame(json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"current","itemId":"cmd","delta":"Hel"}}),&mut io);
    let Event::Text {
        key: stream,
        kind: Kind::Tool,
        append: true,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!("expected streamed command output")
    };
    d.frame(json!({"method":"item/completed","params":{"threadId":"current","item":{"type":"commandExecution","id":"cmd","command":"echo Hello","status":"completed","aggregatedOutput":"Hello","exitCode":0}}}),&mut io);
    let _status = events.try_recv().unwrap();
    let Event::Text {
        key,
        text,
        kind: Kind::Tool,
        append: false,
    } = events.try_recv().unwrap()
    else {
        panic!("expected authoritative snapshot")
    };
    assert_eq!(key, stream);
    assert_eq!(text, "Hello");
    for thread in ["other", "current"] {
        d.frame(json!({"method":"thread/tokenUsage/updated","params":{"threadId":thread,"turnId":"turn","tokenUsage":{"total":{"totalTokens":15400},"last":{"inputTokens":1100,"outputTokens":20,"totalTokens":1120},"modelContextWindow":8192}}}),&mut io);
    }
    let Event::Text {
        key,
        text,
        kind: Kind::Usage,
        append: false,
    } = events.try_recv().unwrap()
    else {
        panic!("expected usage summary")
    };
    assert_eq!(key, "turn:tokens");
    assert_eq!(
        text,
        "Tokens · entrada: 1.100 · saída: 20 · total da última chamada: 1.120 · total da conversa: 15.400 · janela de contexto: 8.192"
    );
    assert!(matches!(events.try_recv().unwrap(), Event::ContextUsage {
        used: Some(1120), total: Some(8192),
    }));
    assert!(events.try_recv().is_err());
}

#[test]
fn usage_snapshots_do_not_fill_missing_fields_from_prior_updates_or_billed_totals() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.thread = "current".into();
    for (thread, usage, expected) in [
        (None, json!({"last":{"totalTokens":42}}), None),
        (Some("current"), json!({"last":{"totalTokens":0},"modelContextWindow":8192}), Some((Some(0), Some(8192)))),
        (Some("current"), json!({"last":{"totalTokens":34}}), Some((Some(34), None))),
        (Some("current"), json!({"last":{"inputTokens":22},"modelContextWindow":4096}), Some((None, Some(4096)))),
        (Some("current"), json!({"total":{"totalTokens":99000}}), None),
    ] {
        d.frame(json!({"method":"thread/tokenUsage/updated","params":{
            "threadId":thread,"turnId":"turn","tokenUsage":usage,
        }}), &mut io);
        let mut snapshots = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                Event::ContextUsage { used, total } => Some((used, total)),
                _ => None,
            });
        assert_eq!(snapshots.next(), expected);
        assert_eq!(snapshots.next(), None);
    }
}

#[test]
fn plans_replace_only_the_active_turn_snapshot_and_clear_on_the_next_turn() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.thread = "root".into();
    let start = |id: &str| json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":id,"items":[],"status":"inProgress"}}});
    let snapshot = |thread: &str, turn: &str, plan: Value| json!({"method":"turn/plan/updated","params":{
        "threadId":thread,"turnId":turn,"explanation":null,"plan":plan
    }});
    let plans = || std::iter::from_fn(|| events.try_recv().ok()).filter_map(|e| match e {
        Event::Plan(items) => Some(items),
        Event::Text { kind: Kind::Info, .. } => panic!("plan repeated as flat status text"),
        _ => None,
    }).collect::<Vec<_>>();
    d.frame(start("first"), &mut io);
    d.frame(snapshot("root", "first", json!([
        {"step":"A","status":"completed"},{"step":"B","status":"inProgress"},{"step":"C","status":"pending"}
    ])), &mut io);
    d.frame(snapshot("root", "first", json!([])), &mut io);
    d.frame(snapshot("root", "first", json!([{"step":"D","status":"newStatus"}])), &mut io);
    d.frame(snapshot("root", "first", Value::Null), &mut io);
    d.frame(snapshot("other", "first", json!([])), &mut io);
    d.frame(json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"first","items":[],"status":"completed"}}}), &mut io);
    d.frame(snapshot("root", "first", json!([])), &mut io);
    let step = |title: &str, state| PlanItem { title: title.into(), state };
    assert_eq!(plans(), vec![vec![step("A", WorkState::Done), step("B", WorkState::Running),
        step("C", WorkState::Pending)], vec![], vec![step("D", WorkState::Unknown)]]);
    d.frame(start("second"), &mut io);
    d.frame(snapshot("root", "first", json!([{"step":"stale","status":"pending"}])), &mut io);
    assert_eq!(plans(), vec![Vec::<PlanItem>::new()]);
}

#[test]
fn wait_and_partial_collab_results_preserve_individual_receiver_states() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.thread = "root".into();
    d.turn = Some("turn".into());
    let call = |method: &str, id: &str, tool: &str, status: &str, receivers: Value, states: Value| {
        let mut params = json!({"threadId":"root","turnId":"turn","item":{
            "type":"collabAgentToolCall","id":id,"tool":tool,"status":status,"senderThreadId":"root",
            "receiverThreadIds":receivers,"agentsStates":states,"model":null,"reasoningEffort":null,
            "prompt":if tool == "spawnAgent" {Some("Review parser")} else {None}
        }});
        params[if method == "item/started" {"startedAtMs"} else {"completedAtMs"}] = json!(123);
        json!({"method":method,"params":params})
    };
    d.frame(call("item/started", "spawn", "spawnAgent", "inProgress", json!([]), json!({})), &mut io);
    d.frame(call("item/completed", "spawn", "spawnAgent", "completed", json!(["a"]),
        json!({"a":{"status":"running","message":null}})), &mut io);
    d.frame(call("item/started", "wait", "wait", "inProgress", json!(["a","b","c"]), json!({})), &mut io);
    // A completed wait with no received results does not finish any agent.
    d.frame(call("item/completed", "wait", "wait", "completed", json!([]), json!({})), &mut io);
    d.frame(call("item/completed", "wait2", "wait", "failed", json!(["a","b","c"]),
        json!({"b":{"status":"completed","message":"Reviewed"},"c":{"status":"errored","message":"No model"}})), &mut io);
    let mut workers = vec![];
    let mut calls = vec![];
    while let Ok(e) = events.try_recv() {
        match e {
            Event::Worker(w) => workers.push((w.id, w.state, w.detail)),
            Event::Text { kind: Kind::Tool, key, .. } => calls.push(key),
            _ => {}
        }
    }
    assert_eq!(calls, ["spawn", "spawn", "wait", "wait", "wait2"]);
    assert_eq!(workers, vec![
        ("a".into(), WorkState::Running, Some("Review parser".into())),
        ("b".into(), WorkState::Unknown, None), ("c".into(), WorkState::Unknown, None),
        ("b".into(), WorkState::Done, Some("Reviewed".into())),
        ("c".into(), WorkState::Failed, Some("No model".into())),
    ]);
}

#[test]
fn child_activity_can_finish_after_its_parent_without_reopening_or_overwriting_a_later_turn() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.thread = "root".into();
    d.turn = Some("first".into());
    let thread = |id: &str, parent: &str| json!({"method":"thread/started","params":{"thread":{
        "id":id,"source":{"subAgent":{"thread_spawn":{"depth":1,"parent_thread_id":parent,"agent_nickname":"Ada"}}},
        "agentNickname":"Ada","status":{"type":"active","activeFlags":[]},"turns":[]
    }}});
    let activity = |kind: &str| json!({"method":"item/completed","params":{
        "threadId":"root","turnId":"first","completedAtMs":123,"item":{"type":"subAgentActivity",
        "id":"activity","kind":kind,"agentThreadId":"worker","agentPath":"/root/review"}
    }});
    let status = |id: &str, ty: &str| json!({"method":"thread/status/changed","params":{
        "threadId":id,"status":{"type":ty}
    }});
    d.frame(thread("neighbor", "other"), &mut io);
    d.frame(status("neighbor", "systemError"), &mut io);
    d.frame(thread("worker", "root"), &mut io);
    let Event::Worker(w) = events.try_recv().unwrap() else { panic!("child missing") };
    assert_eq!((w.id.as_str(), w.name.as_deref(), w.state), ("worker", Some("Ada"), WorkState::Running));
    d.frame(json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"first","items":[],"status":"completed"}}}), &mut io);
    assert!(matches!(events.try_recv().unwrap(), Event::TurnFinished));
    assert!(matches!(events.try_recv().unwrap(), Event::Busy(false)));
    d.frame(status("worker", "idle"), &mut io);
    d.frame(activity("interrupted"), &mut io);
    let Event::Worker(w) = events.try_recv().unwrap() else { panic!("late activity missing") };
    assert_eq!((w.id.as_str(), w.state), ("worker", WorkState::Cancelled));
    assert!(events.try_recv().is_err());
    d.frame(json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":"next","items":[],"status":"inProgress"}}}), &mut io);
    d.frame(activity("completed"), &mut io);
    assert!(matches!(events.try_recv().unwrap(), Event::Busy(true)));
    assert!(events.try_recv().is_err());
    // A genuinely later outcome for the same worker still names its original
    // parent turn. Only the old timestamp above, not the parent ID, was stale.
    let mut later = activity("completed");
    later["params"]["completedAtMs"] = json!(200);
    d.frame(later, &mut io);
    assert!(matches!(events.try_recv().unwrap(), Event::Worker(w) if w.id == "worker" && w.state == WorkState::Done));
}

#[test]
fn a_child_without_a_timestamp_can_finish_its_assignment_during_a_later_turn() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, rx) = Wire::test();
    d.thread = "root".into();
    let start = |turn| json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":turn}}});
    let activity = |turn, kind| json!({"method":"item/completed","params":{"threadId":"root","turnId":turn,
        "item":{"type":"subAgentActivity","kind":kind,"agentThreadId":"worker"}}});
    let states = || std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|e| match e {
        Event::Worker(w) => Some(w.state), _ => None,
    }).collect::<Vec<_>>();
    d.frame(start("first"), &mut io);
    d.frame(json!({"method":"thread/started","params":{"thread":{"id":"worker","parentThreadId":"root","status":{"type":"active"}}}}), &mut io);
    d.frame(json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"first","status":"completed"}}}), &mut io);
    d.frame(start("next"), &mut io);
    d.frame(activity("first", "completed"), &mut io);
    assert_eq!(states(), [WorkState::Running, WorkState::Done]);
    let mut reassigned = activity("next", "started");
    reassigned["params"]["startedAtMs"] = json!(100);
    d.frame(reassigned, &mut io);
    d.frame(json!({"method":"thread/status/changed","params":{"threadId":"worker","status":{"type":"active"}}}), &mut io);
    let mut stale = activity("first", "interrupted");
    stale["params"]["completedAtMs"] = json!(150);
    d.frame(stale, &mut io);
    let mut out_of_order = activity("next", "completed");
    out_of_order["params"]["completedAtMs"] = json!(90);
    d.frame(out_of_order, &mut io);
    assert_eq!(states(), [WorkState::Running]);
    d.frame(activity("next", "completed"), &mut io);
    assert_eq!(states(), [WorkState::Done]);
}

#[test]
fn only_a_successful_send_input_transfers_the_receiver_to_the_new_turn() {
    for (outcome, expected) in [("failed", WorkState::Done), ("completed", WorkState::Cancelled)] {
        let mut driver = Driver::new(false, Path::new("."));
        let (mut io, events) = Wire::test();
        driver.thread = "root".into();
        let start = |turn| json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":turn}}});
        let activity = |turn, kind| json!({"method":"item/completed","params":{"threadId":"root","turnId":turn,
            "item":{"type":"subAgentActivity","kind":kind,"agentThreadId":"worker"}}});
        let call = |method, status| json!({"method":method,"params":{"threadId":"root","turnId":"second",
            "item":{"type":"collabAgentToolCall","id":"send","tool":"sendInput","status":status,"receiverThreadIds":["worker"]}}});
        driver.frame(start("first"), &mut io);
        driver.frame(activity("first","started"), &mut io);
        driver.frame(json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"first","status":"completed"}}}), &mut io);
        driver.frame(start("second"), &mut io);
        driver.frame(call("item/started","inProgress"), &mut io);
        driver.frame(call("item/completed",outcome), &mut io);
        driver.frame(json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"second","status":"completed"}}}), &mut io);
        driver.frame(start("third"), &mut io);
        driver.frame(activity("first","completed"), &mut io);
        driver.frame(activity("second","interrupted"), &mut io);
        let states = std::iter::from_fn(|| events.try_recv().ok()).filter_map(|e| match e {
            Event::Worker(w) => Some(w.state), _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(states, [WorkState::Running, expected], "sendInput {outcome}");
    }
}

#[test]
fn rolling_rate_limit_updates_reach_the_chat_as_partial_limits() {
    let mut d = Driver::new(false, Path::new("."));
    let (mut io, events) = Wire::test();
    d.frame(json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
        "limitId":"codex","planType":null,
        "primary":{"usedPercent":35,"windowDurationMins":300,"resetsAt":1_796_917_535},"secondary":null
    }}}), &mut io);
    d.frame(json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
        "limitId":"codex_other","primary":{"usedPercent":90,"windowDurationMins":300}
    }}}), &mut io);
    d.frame(json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
        "limitId":"codex","credits":{"hasCredits":true,"unlimited":false,"balance":"42.5"}
    }}}), &mut io);
    let limits: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).filter_map(|event| match event {
        Event::RateLimits(reading) => Some(reading), _ => None,
    }).collect();
    assert_eq!(limits, [Reading { credits: None, plan: None, windows: vec![Window {
        kind: WindowKind::FiveHour, used: 35.,
        resets_at: Some(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_796_917_535)),
    }] }, Reading { credits: Some(crate::quota::Credits::Balance(42.5)), ..Reading::default() }],
        "credit-only updates count, but another metered bucket does not");
}
