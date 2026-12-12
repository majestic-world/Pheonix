use super::*;
use async_channel::Receiver;
use crate::chat::prompt::mixed_fixture;
use std::time::{Duration, Instant};

struct Peer {
    driver: Driver,
    wire: Wire,
    events: Receiver<Event>,
}

impl Peer {
    fn new() -> Self {
        let (wire, events) = Wire::test();
        Self {
            driver: Driver::new(Agent::Omp, Path::new(".")),
            wire,
            events,
        }
    }

    fn call(&mut self) -> Value {
        let [request]: [Value; 1] = self
            .wire
            .test_frames()
            .try_into()
            .expect("one outbound request");
        request
    }

    fn answer(&mut self, request: &Value, result: Value) {
        self.frame(json!({"jsonrpc":"2.0", "id":request["id"], "result":result}));
    }

    fn frame(&mut self, v: Value) {
        self.driver.frame(v, &mut self.wire);
    }
    fn action(&mut self, a: Action) {
        self.driver.action(a, &mut self.wire);
    }
    fn drain(&self) -> Vec<Event> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }
    fn update(&mut self, session: &str, update: Value) {
        self.frame(json!({"jsonrpc":"2.0", "method":"session/update", "params":{"sessionId":session, "update":update}}));
    }
    fn start(&mut self) -> Value {
        self.driver.start(&mut self.wire);
        let init = self.call();
        assert_eq!(init["method"], "initialize");
        self.answer(&init, json!({"protocolVersion":1}));
        let open = self.call();
        assert_eq!(open["method"], "session/new");
        assert!(Path::new(open["params"]["cwd"].as_str().unwrap()).is_absolute());
        open
    }
    fn open(result: Value) -> Self {
        let mut p = Self::new();
        let open = p.start();
        p.answer(&open, result);
        p
    }
    fn prompt(&mut self) -> Value {
        self.action(Action::Send("question".into()));
        let call = self.call();
        assert_eq!(
            call["params"],
            json!({"sessionId":"s", "prompt":[{"type":"text","text":"question"}]})
        );
        call
    }
    fn ask(&mut self, id: Value) -> String {
        self.frame(json!({"jsonrpc":"2.0", "id":id, "method":"session/request_permission", "params":{
            "sessionId":"s", "toolCall":{"toolCallId":"tool", "title":"Run", "kind":"execute", "rawInput":{"command":"echo ok"}},
            "options":[{"name":"Allow once", "kind":"allow_once", "optionId":"once"}, {"name":"Deny", "kind":"reject_once", "optionId":"no"}]
        }}));
        assert!(self.wire.test_frames().is_empty(), "must wait for the user");
        self.drain()
            .into_iter()
            .find_map(|event| match event {
                Event::Ask { id, title, choices }
                    if title.contains("echo ok") && choices[1].id == "no" =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap()
    }
}

#[test]
fn resume_uses_advertised_methods_and_keeps_the_id_when_the_reply_omits_it() {
    for (agent, capabilities, method) in [
        (Agent::Omp, json!({"loadSession":true,"sessionCapabilities":{"resume":{}}}), "session/resume"),
        (Agent::OpenCode, json!({"loadSession":true}), "session/load"),
    ] {
        let mut peer = Peer::new();
        peer.driver.agent = agent;
        peer.wire.session_id.set("s".into()).unwrap();
        peer.driver.start(&mut peer.wire);
        let init = peer.call();
        peer.answer(&init, json!({"protocolVersion":1,"agentCapabilities":capabilities}));
        let open = peer.call();
        assert_eq!(open["method"], method);
        assert_eq!(open["params"]["sessionId"], "s");
        assert!(Path::new(open["params"]["cwd"].as_str().unwrap()).is_absolute());
        assert_eq!(open["params"]["mcpServers"], json!([]));
        if method == "session/load" {
            peer.update("s", json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old"}}));
            assert!(peer.drain().is_empty(), "replay is not live activity");
        }
        peer.answer(&open, json!({}));
        assert!(peer.wire.ready);
        assert_eq!(peer.prompt()["method"], "session/prompt");
    }
}

#[test]
fn unavailable_or_mismatched_acp_resume_closes_without_session_new() {
    for load in [false, true] {
        let mut peer = Peer::new();
        peer.wire.session_id.set("s".into()).unwrap();
        peer.driver.start(&mut peer.wire);
        let init = peer.call();
        peer.answer(&init, json!({"protocolVersion":1,"agentCapabilities":{"loadSession":load}}));
        if load {
            let request = peer.call();
            assert_eq!(request["method"], "session/load");
            peer.answer(&request, json!({"sessionId":"other"}));
        }
        assert!(peer.wire.test_frames().is_empty());
        assert!(matches!(peer.drain().last(), Some(Event::Closed(_))));
        assert!(!peer.wire.ready);
    }
}

#[test]
fn silent_send_expires_but_an_accepted_turn_has_no_send_deadline() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.drain();
    let sent = Instant::now();
    peer.wire.dispatch(&mut peer.driver, Action::Send("question".into()), sent);
    let request = peer.call();
    assert_eq!(request["method"], "session/prompt");
    peer.update("s", json!({"sessionUpdate":"usage_update","used":30000,"size":500000}));
    assert!(!peer.drain().iter().any(|e| matches!(e, Event::SendAccepted)));
    let (expires, message) = peer.wire.deadline(sent).unwrap();
    assert_eq!(expires, sent + Duration::from_secs(120));
    assert!(message.contains("sem confirmar o envio"));

    peer.update("s", json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Thinking"}}));
    assert!(matches!(peer.drain().as_slice(), [Event::SendAccepted, Event::Busy(true), Event::Text { kind: Kind::Thought, .. }]));
    assert!(peer.wire.deadline(sent).is_none(), "do not cut off a long accepted response");
}

#[test]
fn cancelling_a_silent_send_shortens_the_wait_and_acknowledgment_preserves_the_session() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.drain();
    let sent = Instant::now();
    let stopped = sent + Duration::from_secs(3);
    peer.wire.dispatch(&mut peer.driver, Action::Send("question".into()), sent);
    let request = peer.call();
    peer.wire.dispatch(&mut peer.driver, Action::Cancel, stopped);
    assert_eq!(peer.call()["method"], "session/cancel");
    let (expires, message) = peer.wire.deadline(sent).unwrap();
    assert_eq!(expires, stopped + Duration::from_secs(10));
    assert!(message.contains("não respondeu ao cancelamento"));
    peer.answer(&request, json!({"stopReason":"cancelled"}));
    assert!(matches!(peer.drain().as_slice(), [Event::Text { kind: Kind::Info, .. }, Event::SendCancelled, Event::Busy(false)]));
    assert!(peer.wire.deadline(sent).is_none());
    peer.prompt();
}

#[test]
fn late_activity_does_not_unblock_a_cancellation_the_agent_has_not_answered() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.drain();
    let sent = Instant::now();
    peer.wire.dispatch(&mut peer.driver, Action::Send("question".into()), sent);
    let request = peer.call();
    peer.wire.dispatch(&mut peer.driver, Action::Cancel, sent);
    peer.call();
    peer.update("s", json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Late activity"}}));
    assert!(matches!(peer.drain().as_slice(), [Event::SendAccepted, Event::Busy(true), Event::Text { kind: Kind::Thought, .. }]));
    assert_eq!(peer.wire.deadline(sent).unwrap().0, sent + Duration::from_secs(10));
    peer.answer(&request, json!({"stopReason":"cancelled"}));
    assert!(matches!(peer.drain().last(), Some(Event::Busy(false))));
    assert!(peer.wire.deadline(sent).is_none());
}

#[test]
fn rejected_send_clears_the_deadline_before_the_next_attempt() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.drain();
    let sent = Instant::now();
    peer.wire.dispatch(&mut peer.driver, Action::Send("question".into()), sent);
    let request = peer.call();
    peer.frame(json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32602,"message":"rejected"}}));
    assert!(matches!(peer.drain().as_slice(), [Event::Text { kind: Kind::Error, .. }, Event::SendRejected, Event::Busy(false)]));
    assert!(peer.wire.deadline(sent).is_none());
    peer.prompt();
}

#[test]
fn session_commands_survive_bootstrap_and_dispatch_as_native_prompt_text() {
    let update = |list| json!({"sessionUpdate":"available_commands_update", "availableCommands":list});
    for agent in [Agent::Omp, Agent::OpenCode] {
        let mut p = Peer::new();
        p.driver.agent = agent;
        let open = p.start();
        p.update("s", update(json!([{"name":"removed"}])));
        let current = update(json!([
            {"name":"skill:review","description":"Review a change","input":{"hint":"target"}},
            {"name":"summary","description":false,"input":{"hint":"path"}},
            {"name":"/skill:review"}, {"name":"bad name"}, {"name":null}
        ]));
        p.update("s", current.clone());
        p.update("s", update(Value::Null));
        p.update("other", update(json!([{"name":"foreign"}])));
        p.answer(&open, json!({"sessionId":"s"}));
        assert_eq!(p.wire.session_id(), Some("s"));
        let events = p.drain();
        let [Event::Options(_), Event::Commands(commands), Event::ImageSupport(false), Event::Ready] =
            events.as_slice() else { panic!("unexpected bootstrap: {events:?}") };
        assert_eq!(commands.iter().map(|c| (c.name.as_str(), c.description.as_str())).collect::<Vec<_>>(),
            [("skill:review","Review a change"), ("summary","path")]);
        p.action(Action::Send(format!("{} src", commands[0].invocation).into()));
        let request = p.call();
        assert_eq!(request["method"], "session/prompt");
        assert_eq!(request["params"], json!({"sessionId":"s","prompt":[{"type":"text","text":"/skill:review src"}]}));
        p.drain();
        p.update("s", current);
        p.update("other", update(json!([])));
        assert!(p.drain().is_empty());
        p.update("s", update(json!([])));
        assert!(matches!(p.drain().as_slice(), [Event::Commands(commands)] if commands.is_empty()));
    }
}

#[test]
fn image_capability_controls_entire_ordered_request() {
    for supported in [false, true] {
        let mut peer = Peer::new();
        peer.driver.start(&mut peer.wire);
        let init = peer.call();
        peer.answer(&init, json!({"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":supported}}}));
        let open = peer.call();
        peer.answer(&open, json!({"sessionId":"s"}));
        assert!(matches!(peer.drain().as_slice(), [.., Event::ImageSupport(value), Event::Ready] if *value == supported));
        peer.action(Action::Send(mixed_fixture()));
        if supported {
            let request = peer.call();
            assert_eq!(request["params"]["prompt"], json!([
                {"type":"text","text":"before"}, {"type":"image","mimeType":"image/png","data":"+/8="}, {"type":"text","text":"after"}
            ]));
            assert!(peer.drain().is_empty());
            peer.answer(&request, json!({"stopReason":"end_turn"}));
            assert!(matches!(peer.drain().as_slice(), [Event::SendAccepted, Event::Busy(true), Event::TurnFinished, Event::Busy(false)]));
        } else {
            assert!(peer.wire.test_frames().is_empty());
            assert!(matches!(peer.drain().as_slice(), [Event::Text { kind: Kind::Error, .. }, Event::SendRejected, Event::Busy(false)]));
            peer.prompt();
        }
    }
}

#[test]
fn wrong_version_and_auth_failure_never_become_ready() {
    let mut peer = Peer::new();
    peer.driver.start(&mut peer.wire);
    let init = peer.call();
    peer.answer(&init, json!({"protocolVersion":7}));
    assert!(peer.wire.test_frames().is_empty());
    assert!(
        matches!(peer.drain().as_slice(), [Event::Busy(false), Event::Closed(reason)] if reason.contains('7'))
    );

    let mut peer = Peer::new();
    let open = peer.start();
    peer.frame(json!({"jsonrpc":"2.0", "id":open["id"], "error":{"code":-32000,"message":"Auth required"}}));
    assert!(
        matches!(peer.drain().as_slice(), [Event::Busy(false), Event::Closed(reason)] if reason.contains("omp login"))
    );
}

#[test]
fn native_config_replaces_choices_and_orders_the_next_prompt_after_model_change() {
    let mut model = json!({"type":"select", "id":"model", "name":"Model", "currentValue":"a", "options":[
        {"group":"provider", "name":"Provider", "options":[{"value":"a","name":"Alpha"},{"value":"b","name":"Beta"}]}]});
    let mut peer = Peer::open(
        json!({"sessionId":"s", "configOptions":[model], "modes":{"currentModeId":"x","availableModes":[{"id":"x","name":"X"}]}}),
    );
    assert!(
        matches!(peer.drain().as_slice(), [Event::Options(s), Event::ImageSupport(false), Event::Ready] if s.len()==1 && s[0].choices[1].label=="Provider / Beta")
    );
    peer.action(Action::Set {
        key: "model".into(),
        value: "b".into(),
    });
    let set = peer.call();
    assert_eq!(set["method"], "session/set_config_option");
    assert_eq!(
        set["params"],
        json!({"sessionId":"s", "configId":"model", "value":"b"})
    );
    peer.action(Action::Send("use Beta".into()));
    assert!(peer.wire.test_frames().is_empty());
    let speed = json!({"type":"boolean", "id":"fast", "name":"Fast", "currentValue":false});
    assert!(peer.drain().is_empty());
    model["currentValue"] = json!("b");
    peer.answer(&set, json!({"configOptions":[model, speed]}));
    assert_eq!(peer.call()["method"], "session/prompt");
    assert!(
        matches!(peer.drain().as_slice(), [Event::Options(s)] if s.len()==2 && s[0].value=="b" && s[1].key=="fast")
    );
    peer.action(Action::Set {
        key: "fast".into(),
        value: "true".into(),
    });
    let boolean = peer.call();
    assert_eq!(boolean["params"]["value"], true);
    assert_eq!(boolean["params"]["type"], "boolean");
}

#[test]
fn unconfirmed_or_overridden_config_never_releases_the_waiting_prompt() {
    let fast = |value| json!({"type":"boolean","id":"fast","currentValue":value});
    let model = |value| json!({"type":"select","id":"model","currentValue":value,"options":[{"value":"a"},{"value":"b"}]});
    for snapshot in [
        json!([model("b")]), json!([model("b"), fast(false)]),
        json!([model("a"), fast(true)]), json!([model("b"), fast(false), fast(true)]),
    ] {
        let mut p = Peer::open(json!({"sessionId":"s","configOptions":[model("a"),fast(false)]}));
        p.action(Action::Set { key: "model".into(), value: "b".into() });
        let first = p.call();
        p.action(Action::Set { key: "fast".into(), value: "true".into() });
        p.action(Action::Send("use B with Fast".into()));
        p.answer(&first, json!({"configOptions":[model("b"),fast(false)]}));
        let second = p.call();
        p.answer(&second, json!({"configOptions":snapshot}));
        assert!(p.wire.test_frames().is_empty());
        let events = p.drain();
        assert_eq!(events.iter().filter(|e| matches!(e, Event::SendRejected)).count(), 1);
        assert!(!events.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
        let last = events.iter().rev().find_map(|e| match e { Event::Options(s) => Some(s), _ => None }).unwrap();
        assert_eq!(last.len(), snapshot.as_array().unwrap().len());
        assert_eq!(last[0].value, snapshot[0]["currentValue"].as_str().unwrap());
        p.prompt(); // The user can explicitly retry with the reported settings.
    }
}

#[test]
fn cancelling_a_queued_prompt_and_a_failed_write_both_reject_the_draft() {
    let fast = |value| json!({"type":"boolean","id":"fast","currentValue":value});
    let mut p = Peer::open(json!({"sessionId":"s","configOptions":[fast(false)]}));
    p.action(Action::Set { key: "fast".into(), value: "true".into() });
    let set = p.call();
    p.action(Action::Send("cancel me".into()));
    p.action(Action::Cancel);
    p.answer(&set, json!({"configOptions":[fast(true)]}));
    assert!(p.wire.test_frames().is_empty());
    let events = p.drain();
    assert!(events.iter().any(|e| matches!(e, Event::SendRejected)));
    assert!(!events.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
    let (tx, rx) = async_channel::unbounded();
    let mut broken = Wire::new(std::io::Cursor::new([0_u8; 1]), tx, Default::default());
    p.driver.action(Action::Send("not written".into()), &mut broken);
    let result: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(result.iter().any(|e| matches!(e, Event::SendRejected)));
    assert!(!result.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
}

#[test]
fn legacy_mode_and_model_use_native_methods_and_failed_change_does_not_spend_on_old_model() {
    let mut peer = Peer::open(json!({"sessionId":"s",
        "models":{"currentModelId":"a","availableModels":[{"modelId":"a","name":"A"},{"modelId":"b","name":"B"}]},
        "modes":{"currentModeId":"build","availableModes":[{"id":"build","name":"Build"},{"id":"plan","name":"Plan"}]}
    }));
    peer.action(Action::Set {
        key: "mode".into(),
        value: "plan".into(),
    });
    let set = peer.call();
    assert_eq!(set["method"], "session/set_mode");
    assert_eq!(set["params"]["modeId"], "plan");
    peer.answer(&set, json!({}));
    assert!(peer.drain().iter().any(
        |e| matches!(e, Event::Options(s) if s.iter().any(|c| c.key=="mode" && c.value=="plan"))
    ));
    peer.action(Action::Set {
        key: "model".into(),
        value: "b".into(),
    });
    let set = peer.call();
    assert_eq!(set["method"], "session/set_model");
    assert_eq!(set["params"]["modelId"], "b");
    peer.action(Action::Send("wait for B".into()));
    peer.frame(json!({"id":set["id"], "error":{"code":-32602,"message":"unavailable"}}));
    assert!(peer.wire.test_frames().is_empty());
    assert!(matches!(peer.drain().as_slice(), [.., Event::SendRejected, Event::Busy(false)]));
    peer.prompt();
}

#[test]
fn remembered_options_are_not_session_grants_and_only_offered_ids_are_sent() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    for selected in ["session", "agent-remembers"] {
        peer.frame(json!({"id":13,"method":"session/request_permission","params":{
            "sessionId":"s","toolCall":{"toolCallId":"read","title":"Read","rawInput":{"path":"doc"}},
            "options":[{"optionId":"once","name":"Allow once","kind":"allow_once"},
                {"optionId":"agent-remembers","name":"Remember","kind":"allow_always"},
                {"optionId":"session","name":"Allow session","kind":"allow_session"}]
        }}));
        let (id, title, choices) = peer.drain().into_iter().find_map(|e| match e {
            Event::Ask { id, title, choices } => Some((id, title, choices)),
            _ => None,
        }).unwrap();
        assert!(title.contains("não garante"));
        assert!(choices.iter().any(|c| c.id == "agent-remembers" && c.label.contains("memorizar")));
        assert!(!choices.iter().any(|c| c.id == "session" || c.label.contains("nesta sessão")));
        peer.action(Action::Reply { id, choice: selected.into() });
        let response = peer.call();
        let expected = if selected == "agent-remembers" {
            json!({"outcome":"selected","optionId":selected})
        } else {
            json!({"outcome":"cancelled"})
        };
        assert_eq!(response["result"]["outcome"], expected);
    }
}

#[test]
fn duplicate_option_id_cannot_turn_once_into_a_remembered_decision() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    peer.frame(json!({"id":21,"method":"session/request_permission","params":{
        "sessionId":"s","toolCall":{"toolCallId":"read","title":"Read","rawInput":{"path":"doc"}},
        "options":[{"optionId":"ok","name":"Once","kind":"allow_once"},
            {"optionId":"ok","name":"Remember","kind":"allow_always"}]
    }}));
    assert_eq!(peer.call()["result"]["outcome"], json!({"outcome":"cancelled"}));
    assert!(!peer.drain().iter().any(|e| matches!(e, Event::Ask { .. })));
}

#[test]
fn withdrawn_permission_cannot_be_approved_by_a_stale_click_after_id_reuse() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    let old = peer.ask(json!("5"));
    peer.frame(json!({"method":"$/cancel_request", "params":{"requestId":"5"}}));
    let cancelled = peer.call();
    assert_eq!(
        cancelled["result"]["outcome"],
        json!({"outcome":"cancelled"})
    );
    assert!(matches!(peer.drain().as_slice(), [Event::DismissAsk(handle)] if handle == &old));
    let current = peer.ask(json!("5"));
    peer.action(Action::Reply {
        id: old,
        choice: "once".into(),
    });
    assert!(peer.wire.test_frames().is_empty());
    peer.action(Action::Reply {
        id: current,
        choice: "no".into(),
    });
    let selection = peer.call();
    assert_eq!(selection["id"], "5");
    assert_eq!(
        selection["result"]["outcome"],
        json!({"outcome":"selected", "optionId":"no"})
    );
}

#[test]
fn cancelling_answers_all_permissions_and_keeps_turn_busy_until_prompt_reply() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    let prompt = peer.prompt();
    peer.ask(json!(11));
    peer.ask(json!("11"));
    peer.action(Action::Cancel);
    let frames = peer.wire.test_frames();
    assert_eq!(
        frames[0],
        json!({"jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":"s"}})
    );
    for id in [json!(11), json!("11")] {
        assert!(
            frames
                .iter()
                .any(|f| f["id"] == id && f["result"]["outcome"]["outcome"] == "cancelled")
        );
    }
    assert!(!peer.drain().iter().any(|e| matches!(e, Event::Busy(false))));
    peer.answer(&prompt, json!({"stopReason":"cancelled"}));
    assert!(matches!(peer.drain().last(), Some(Event::Busy(false))));
    peer.prompt();
}

#[test]
fn completion_selects_only_the_last_uninterrupted_answer_of_the_matching_request() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    let say = |id: &str| json!({"sessionUpdate":"agent_message_chunk","messageId":id,"content":{"type":"text","text":id}});
    let first = peer.prompt();
    peer.update("s", say("preface"));
    peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"t","title":"Read"}));
    peer.answer(&first, json!({"stopReason":"end_turn"}));
    assert!(!peer.drain().iter().any(|e| matches!(e, Event::FinalAnswer(_))));

    let second = peer.prompt();
    peer.update("s", say("answer"));
    peer.update("foreign", say("unrelated"));
    peer.answer(&first, json!({"stopReason":"end_turn"}));
    let messages = peer.drain();
    let key = messages.iter().find_map(|e| match e {
        Event::Text { key, text, kind: Kind::Assistant, .. } if text == "answer" => Some(key),
        _ => None,
    }).unwrap();
    assert!(!messages.iter().any(|e| matches!(e, Event::FinalAnswer(_))));
    peer.answer(&second, json!({"stopReason":"end_turn"}));
    // The stop gesture can arrive before the UI consumes the already queued final answer.
    peer.action(Action::Cancel);
    assert!(peer.wire.test_frames().is_empty());
    assert!(matches!(peer.drain().as_slice(), [Event::TurnFinished, Event::FinalAnswer(k), Event::Busy(false)] if k == key));

    let third = peer.prompt();
    peer.update("s", say("partial"));
    peer.action(Action::Cancel);
    peer.answer(&third, json!({"stopReason":"end_turn"}));
    assert!(!peer.drain().iter().any(|e| matches!(e, Event::FinalAnswer(_) | Event::TurnFinished | Event::TurnFailed)));
}

#[test]
fn tool_patches_keep_inputs_replace_outputs_and_break_anonymous_text_groups() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    peer.drain();
    let chunk =
        json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":"half"}});
    peer.update("wrong", chunk.clone());
    peer.update("s", chunk.clone());
    peer.update("s", chunk.clone());
    peer.update(
        "s",
        json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}),
    );
    peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"c","title":"Patch","rawInput":{"path":"a.rs"},"content":[{"type":"content","content":{"type":"text","text":"old output"}}]}));
    peer.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"c","status":"completed","rawOutput":"saved", "content":[{"type":"diff","path":"a.rs","oldText":"before","newText":"after"}]}));
    peer.update("s", chunk);
    let events = peer.drain();
    let [
        Event::SendAccepted, Event::Busy(true),
        Event::Text {
            key: first,
            append: true,
            ..
        },
        Event::Text {
            key: more,
            append: true,
            ..
        },
        Event::Text {
            kind: Kind::Thought,
            key: thought,
            ..
        },
        Event::EndThought(closed),
        Event::Text {
            kind: Kind::Tool,
            key: tool,
            ..
        },
        Event::Text {
            key: patched,
            text,
            append: false,
            ..
        },
        Event::Code { path: Some(path), text: diff, append: false, done: true, .. },
        Event::Text { key: last, .. },
    ] = events.as_slice()
    else {
        panic!("unexpected updates: {events:?}");
    };
    assert_eq!(first, more);
    assert_ne!(first, last);
    assert_eq!(tool, patched);
    assert_eq!(closed, thought);
    assert_eq!(path, "a.rs");
    assert_eq!(diff, "-before\n+after");
    assert!(
        text.contains("Patch")
            && text.contains("a.rs")
            && !text.contains("before")
            && text.contains("saved")
    );
    assert!(!text.contains("old output"));
}

#[test]
fn plan_notice_and_parallel_tool_completion_do_not_split_a_thought() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    peer.drain();
    let thought = |text: &str| json!({"sessionUpdate":"agent_thought_chunk",
        "messageId":"m","content":{"type":"text","text":text}});
    peer.update("s", thought("First."));
    for id in ["a", "b"] {
        peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"Read","status":"in_progress"}));
    }
    let fragment = "Examining the next possibility. ".repeat(40);
    peer.update("s", thought("Next: "));
    for update in [
        json!({"sessionUpdate":"plan","entries":[{"content":"Review","priority":"medium","status":"in_progress"}]}),
        json!({"sessionUpdate":"notice","title":"Background notice"}),
        json!({"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed"}),
        json!({"sessionUpdate":"tool_call_update","toolCallId":"b","status":"failed"}),
    ] {
        peer.update("s", update);
        peer.update("s", thought(&fragment));
    }
    peer.update("s", json!({"sessionUpdate":"agent_message_chunk","messageId":"m","content":{"type":"text","text":"Answer"}}));
    let mut phases: Vec<(String, String)> = Vec::new();
    let mut ended = Vec::new();
    for event in peer.drain() {
        match event {
            Event::Text { kind: Kind::Thought, key, text, append: true } => {
                assert!(!ended.contains(&key), "delta after phase end");
                if let Some((last_key, body)) = phases.last_mut() && last_key == &key {
                    body.push_str(&text);
                } else {
                    phases.push((key, text));
                }
            }
            Event::EndThought(key) => ended.push(key),
            _ => {}
        }
    }
    let [first, next] = phases.as_slice() else { panic!("unexpected phases: {phases:?}"); };
    assert_ne!(first.0, next.0);
    assert_eq!(first.1, "First.");
    assert_eq!(next.1, format!("Next: {}", fragment.repeat(4)));
    assert_eq!(ended, [&first.0, &next.0].map(String::as_str));
}

fn workers(events: Vec<Event>) -> Vec<WorkerUpdate> {
    events.into_iter().filter_map(|event| match event {
        Event::Worker(worker) => Some(worker),
        _ => None,
    }).collect()
}

#[test]
fn omp_phases_and_abandonment_survive_the_following_lossy_acp_mirror() {
    let mut p = Peer::open(json!({"sessionId":"s"}));
    p.prompt();
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"t","name":"todo",
        "kind":"think","status":"pending","rawInput":{"op":"drop","task":"Package binaries"}}));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed",
        "rawOutput":{"content":[{"type":"text","text":"Remaining items: none."}],
            "details":{"op":"drop","storage":"session","phases":[
                {"name":"Design","tasks":[{"content":"Review","status":"completed"}]},
                {"name":"Build","tasks":[{"content":"Package binaries","status":"abandoned"}]}
            ]}}}));
    p.update("s", json!({"sessionUpdate":"plan","entries":[
        {"content":"Review","priority":"medium","status":"completed"},
        {"content":"Package binaries","priority":"medium","status":"completed"}
    ]}));
    p.update("foreign", json!({"sessionUpdate":"plan","entries":[]}));
    p.update("s", json!({"sessionUpdate":"plan","entries":[{"content":"New task","status":"new_status"}]}));
    p.update("s", json!({"sessionUpdate":"plan","entries":[]}));
    let events = p.drain();
    assert!(events.iter().any(|e| matches!(e, Event::Text { kind: Kind::Tool, text, .. } if text.contains("Remaining items"))));
    let plans: Vec<_> = events.into_iter().filter_map(|e| match e { Event::Plan(items) => Some(items), _ => None }).collect();
    assert_eq!(plans, vec![
        vec![PlanItem { title:"Design · Review".into(), state:WorkState::Done },
            PlanItem { title:"Build · Package binaries".into(), state:WorkState::Cancelled }],
        vec![PlanItem { title:"New task".into(), state:WorkState::Unknown }], vec![],
    ]);
}

#[test]
fn omp_batch_progress_and_final_results_correlate_by_slot_not_display_name_or_order() {
    let mut p = Peer::open(json!({"sessionId":"s"}));
    p.prompt();
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"batch","name":"task",
        "kind":"other","status":"pending","rawInput":{"context":"Review changes","tasks":[
            {"name":"Audit","agent":"task","task":"Inspect parser"},
            {"agent":"task","steps":["Review storage","Review queries"]}
        ]}}));
    let requested = workers(p.drain());
    assert_eq!(requested.len(), 2);
    assert_ne!(requested[0].id, requested[1].id);
    assert!(requested.iter().all(|w| w.state == WorkState::Pending));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"batch","status":"in_progress",
        "rawOutput":{"content":[{"type":"text","text":"Running 2 agents..."}],
            "details":{"results":[],"progress":[{"index":1,"id":"Cedar","agent":"task",
                "task":"Review storage","status":"running"}]}}}));
    let running = workers(p.drain());
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, requested[1].id);
    assert_eq!(running[0].name.as_deref(), Some("Cedar"));
    assert_eq!(running[0].state, WorkState::Running);
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"batch",
        "rawOutput":{"details":{"progress":[{"index":1,"id":"Cedar","currentToolIntent":"Checking query bounds"}]}}}));
    let patch = workers(p.drain());
    assert_eq!(patch.len(), 1);
    assert_eq!((&patch[0].id, patch[0].state), (&requested[1].id, WorkState::Running));
    assert_eq!(patch[0].detail.as_deref(), Some("Checking query bounds"));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"batch","status":"completed",
        "rawOutput":{"content":[{"type":"text","text":"Results"}],"details":{"results":[
            {"index":1,"id":"Cedar","task":"Review storage","exitCode":1,"aborted":true},
            {"index":0,"id":"Audit2","task":"Inspect parser","exitCode":0,"aborted":false}
        ]}}}));
    let finished = workers(p.drain());
    assert_eq!(finished.len(), 2);
    assert_eq!((&finished[0].id, finished[0].state), (&requested[1].id, WorkState::Cancelled));
    assert_eq!((&finished[1].id, finished[1].state), (&requested[0].id, WorkState::Done));
    assert_eq!(finished[1].name.as_deref(), Some("Audit2"));
}

#[test]
fn omp_cancellation_and_spawn_failure_close_only_unconfirmed_slots() {
    for (stop, expected) in [("cancelled", WorkState::Cancelled), ("failed", WorkState::Failed)] {
        let mut p = Peer::open(json!({"sessionId":"s"}));
        let call = p.prompt();
        p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"batch","name":"task","rawInput":{
            "tasks":[{"task":"Not allocated yet"},{"task":"Already working"}]}}));
        let requested = workers(p.drain());
        p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"batch","rawOutput":{
            "details":{"progress":[{"index":1,"id":"Runner","status":"running"}]}}}));
        let confirmed = workers(p.drain());
        assert_eq!(confirmed[0].id, requested[1].id);
        if stop == "cancelled" {
            p.action(Action::Cancel);
            p.answer(&call, json!({"stopReason":"cancelled"}));
        } else {
            p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"batch","status":"failed"}));
            p.answer(&call, json!({"stopReason":"end_turn"}));
        }
        let closed = workers(p.drain());
        assert_eq!(closed.len(), 1);
        assert_eq!((&closed[0].id, closed[0].state), (&requested[0].id, expected));
    }
}

#[test]
fn omp_detached_ack_is_not_completion_and_wait_resolves_only_the_observed_worker() {
    let mut p = Peer::open(json!({"sessionId":"s"}));
    let call = p.prompt();
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"spawn","name":"task","rawInput":{}}));
    assert!(workers(p.drain()).is_empty());
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"spawn","status":"completed",
        "rawOutput":{"content":[{"type":"text","text":"Spawned Audit"}],"details":{"results":[],
            "async":{"state":"running","jobId":"Audit","type":"task"},
            "progress":[{"index":0,"id":"Audit","agent":"task","status":"running","task":"Review parser"}]}}}));
    p.answer(&call, json!({"stopReason":"end_turn"}));
    let spawned = workers(p.drain());
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].state, WorkState::Running);
    p.prompt();
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"w","name":"wait","rawInput":{}}));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"w","status":"completed",
        "rawOutput":{"details":{"op":"wait","jobs":[
            {"id":"shell-1","type":"bash","status":"completed"},
            {"id":"Audit","agentUrlId":"Audit","type":"task","status":"failed","errorText":"Stopped"}
        ]}}}));
    let result = workers(p.drain());
    assert_eq!(result.len(), 1);
    assert_eq!((&result[0].id, result[0].state), (&spawned[0].id, WorkState::Failed));
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"r","name":"read","rawInput":{"path":"proc://"}}));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"r","status":"completed",
        "rawOutput":{"details":{"proc":{"jobs":[{"type":"bash","id":"sh","status":"running"}],
            "agents":[{"id":"Other","parentId":"main","live":false,"activity":"Reading"}]}}}}));
    let registry = workers(p.drain());
    assert_eq!(registry.len(), 1);
    assert_eq!((registry[0].name.as_deref(), registry[0].state), (Some("Other"), WorkState::Unknown));
}

#[test]
fn omp_final_only_results_do_not_invent_intermediate_states_or_assume_an_exit_code() {
    let mut p = Peer::open(json!({"sessionId":"s"}));
    p.prompt();
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"f","name":"task","rawInput":{}}));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"f","status":"completed",
        "rawOutput":{"content":[{"type":"text","text":"Success"}],"details":{"results":[
            {"id":"A","index":0,"exitCode":0,"error":"Invalid output"},
            {"id":"B","index":1,"output":"All done!"}
        ]}}}));
    let seen = workers(p.drain());
    assert_eq!(seen.iter().map(|w| w.state).collect::<Vec<_>>(), [WorkState::Failed, WorkState::Unknown]);
}

#[test]
fn opencode_child_lifecycle_wins_over_spawn_ack_and_keeps_child_content_out_of_parent_plan() {
    let mut p = Peer::new();
    p.driver.agent = Agent::OpenCode;
    p.driver.start(&mut p.wire);
    let init = p.call();
    assert_eq!(init["params"]["clientCapabilities"]["_meta"]["opencode/child-session-updates"], true);
    p.answer(&init, json!({"protocolVersion":1}));
    let open = p.call();
    p.answer(&open, json!({"sessionId":"s"}));
    p.prompt();
    let note = |root: &str, status: &str| json!({"jsonrpc":"2.0","method":"opencode/session/child_update",
        "params":{"type":"status","rootSessionId":root,"parentSessionId":root,"depth":1,
            "childSessionId":"child","title":"Audit","status":status}});
    p.frame(note("other","failed"));
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"c","name":"subagent","rawInput":{},"status":"pending"}));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"c","status":"in_progress",
        "rawInput":{"agent":"review","description":"Inspect parser","prompt":"Look for parser errors"}}));
    p.frame(note("s","created"));
    p.frame(note("s","running"));
    p.update("s", json!({"sessionUpdate":"plan","_meta":{"opencode/child-session":{"id":"child","title":"Audit"}},"entries":[]}));
    p.frame(note("s","interrupted"));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"c","status":"completed",
        "rawOutput":{"metadata":{"sessionID":"child","status":"running"}}}));
    let events = p.drain();
    assert!(!events.iter().any(|e| matches!(e, Event::Plan(_))));
    let children = workers(events);
    assert!(children.iter().all(|w| w.id == "child"));
    assert_eq!(children.iter().map(|w| w.state).collect::<Vec<_>>(),
        [WorkState::Pending, WorkState::Running, WorkState::Cancelled, WorkState::Cancelled]);
    assert_eq!(children.last().unwrap().detail.as_deref(), Some("Inspect parser"));
}

#[test]
fn opencode_todowrite_publishes_confirmed_metadata_not_proposed_input() {
    let mut p = Peer::open(json!({"sessionId":"s"}));
    p.driver.agent = Agent::OpenCode;
    p.prompt();
    p.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"t","name":"todowrite","rawInput":{"todos":[]}}));
    p.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed",
        "rawOutput":{"metadata":{"todos":[{"content":"Migrate data","status":"cancelled"}]}}}));
    let plans: Vec<_> = p.drain().into_iter().filter_map(|e| match e { Event::Plan(items) => Some(items), _ => None }).collect();
    assert_eq!(plans, vec![vec![PlanItem { title:"Migrate data".into(), state:WorkState::Cancelled }]]);
}

#[test]
fn named_thoughts_reusing_a_message_id_do_not_reopen_an_earlier_phase() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    let prompt = peer.prompt();
    peer.drain();
    for (tag, value) in [("agent_thought_chunk", "one"), ("agent_thought_chunk", "!"),
        ("agent_message_chunk", "answer"), ("agent_thought_chunk", "two")] {
        peer.update("s", json!({"sessionUpdate":tag,"messageId":"same","content":{"type":"text","text":value}}));
    }
    peer.answer(&prompt, json!({"stopReason":"end_turn"}));
    let events = peer.drain();
    let [Event::SendAccepted, Event::Busy(true), Event::Text { key: first, .. }, Event::Text { key: continuation, .. }, Event::EndThought(end_first),
        Event::Text { kind: Kind::Assistant, .. }, Event::Text { key: second, .. }, Event::TurnFinished, Event::EndThought(end_second),
        Event::Busy(false)] = events.as_slice() else { panic!("unexpected phases: {events:?}"); };
    assert_eq!(first, continuation);
    assert_eq!(first, end_first);
    assert_ne!(first, second);
    assert_eq!(second, end_second);
}

#[test]
fn edit_input_and_final_diff_share_a_row_and_keep_non_code_results() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    peer.drain();
    peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"call","kind":"edit",
        "rawInput":{"filePath":"a","oldString":"before","newString":"draft","replaceAll":true}}));
    peer.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"call","status":"completed",
        "rawOutput":{"details":{"path":"a","oldText":"same\nbefore","newText":"same\nafter","count":1},
        "content":[{"type":"text","text":"saved"}]},
        "content":[{"type":"diff","path":"a","oldText":"same\nbefore","newText":"same\nafter"}]}));
    let events = peer.drain();
    let [Event::SendAccepted, Event::Busy(true), Event::Text { text: preview, .. }, Event::Code { key: k1, text: d1, done: false, .. },
        Event::Text { text: result, .. }, Event::Code { key: k2, text: d2, done: true, .. }] = events.as_slice()
        else { panic!("unexpected revisions: {events:?}"); };
    assert_eq!(k1, k2);
    assert_eq!(d1, "-before\n+draft");
    assert_eq!(d2, " same\n-before\n+after");
    assert!(preview.contains("replaceAll") && !preview.contains("draft"));
    assert!(result.contains("saved") && result.contains("count") && !result.contains("after"));
}

#[test]
fn hashline_edits_show_only_supplied_file_bytes_and_close_on_status_only_failure() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.prompt();
    peer.drain();
    peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"edit","kind":"edit","rawInput":{
        "input":"*** Begin Patch\n[lib.rs#AB12]\nCUT 3.=4\nPUT >4:\n+let x = 1;\n++literal\n*** End Patch"}}));
    peer.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"edit","status":"failed",
        "rawOutput":"snapshot changed"}));
    let events = peer.drain();
    let [Event::SendAccepted, Event::Busy(true), Event::Text { text: input, .. }, Event::Code { key: a, path: Some(path), text: body, done: false, .. },
        Event::Text { text: result, .. }, Event::Code { key: b, text: end, append: true, done: true, .. }]
        = events.as_slice() else { panic!("unexpected edit: {events:?}"); };
    assert_eq!(a, b);
    assert_eq!(path, "lib.rs");
    assert_eq!(body, "+let x = 1;\n++literal");
    assert!(input.contains("CUT 3.=4") && !input.contains("let x"));
    assert!(result.contains("snapshot changed") && end.is_empty());
}

#[test]
fn prompt_error_releases_turn_and_never_discloses_an_answer_to_a_foreign_session() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    let prompt = peer.prompt();
    peer.frame(json!({"id":51,"method":"session/request_permission","params":{"sessionId":"other",
        "toolCall":{"toolCallId":"cmd","title":"Run"}, "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}));
    assert_eq!(
        peer.call()["result"]["outcome"],
        json!({"outcome":"cancelled"})
    );
    assert!(!peer.drain().iter().any(|e| matches!(e, Event::Ask { .. })));
    peer.frame(json!({"id":prompt["id"],"error":{"code":-32603,"message":"Generation failed","data":{"detail":"provider offline"}}}));
    assert!(
        matches!(peer.drain().as_slice(), [Event::Text {kind:Kind::Error,text,..}, Event::SendRejected, Event::Busy(false)] if text.contains("provider offline"))
    );
    peer.prompt();
}

#[test]
fn unrelated_activity_cannot_commit_a_refused_draft() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.driver.agent = Agent::OpenCode;
    let first = peer.prompt();
    let old_message = json!({"sessionUpdate":"agent_message_chunk","messageId":"old","content":{"type":"text","text":"late"}});
    peer.update("s", old_message.clone());
    peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"old-call","title":"Inspect"}));
    peer.answer(&first, json!({"stopReason":"end_turn"}));
    peer.drain();

    let second = peer.prompt();
    peer.answer(&first, json!({"stopReason":"end_turn"}));
    peer.update("other", json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"other"}}));
    peer.update("s", old_message);
    peer.update("s", json!({"sessionUpdate":"tool_call_update","toolCallId":"old-call","status":"completed"}));
    peer.update("s", json!({"sessionUpdate":"usage_update","used":12}));
    peer.update("s", json!({"sessionUpdate":"plan","entries":[]}));
    peer.update("s", json!({"sessionUpdate":"notice","title":"Global notice"}));
    peer.update("s", json!({"sessionUpdate":"tool_call","toolCallId":"child-call","title":"Inspect",
        "_meta":{"opencode/child-session":{"id":"child"}}}));
    peer.frame(json!({"id":25,"method":"session/request_permission","params":{"sessionId":"s",
        "toolCall":{"toolCallId":"child-call","title":"Inspect child"},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}]}}));
    peer.answer(&second, json!({"stopReason":"refusal"}));
    let events = peer.drain();
    assert!(events.iter().any(|e| matches!(e, Event::Ask {title,..} if title.contains("Inspect child"))));
    assert_eq!(peer.call()["result"]["outcome"]["outcome"], "cancelled");
    assert!(!events.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
    assert!(matches!(events.as_slice(), [.., Event::SendRejected, Event::Busy(false)]));
    let retry = peer.prompt();
    peer.update("s", json!({"sessionUpdate":"agent_message_chunk","messageId":"new","content":{"type":"text","text":"reply"}}));
    peer.frame(json!({"id":retry["id"],"error":{"code":-32603,"message":"after the reply"}}));
    let events = peer.drain();
    assert!(matches!(events.as_slice(), [Event::SendAccepted, Event::Busy(true), Event::Text {kind:Kind::Assistant,..},
        Event::Text {kind:Kind::Error,..}, Event::TurnFailed, Event::Busy(false)]));
}

#[test]
fn cancelling_before_ack_waits_for_the_rpc_without_consuming_the_draft() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.drain();
    let call = peer.prompt();
    peer.action(Action::Cancel);
    peer.action(Action::Cancel);
    assert_eq!(peer.call()["method"], "session/cancel");
    peer.frame(json!({"id":23,"method":"session/request_permission","params":{"sessionId":"s",
        "toolCall":{"toolCallId":"late","title":"Inspect"},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}]}}));
    assert_eq!(peer.call()["result"]["outcome"]["outcome"], "cancelled");
    assert!(peer.drain().is_empty());
    peer.answer(&call, json!({"stopReason":"cancelled"}));
    assert!(matches!(peer.drain().as_slice(), [Event::Text {kind:Kind::Info,..}, Event::SendCancelled, Event::Busy(false)]));
    peer.prompt();
    peer.frame(json!({"id":24,"method":"session/request_permission","params":{"sessionId":"s",
        "toolCall":{"toolCallId":"new","title":"Inspect"},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}]}}));
    assert!(matches!(peer.drain().as_slice(), [Event::SendAccepted, Event::Busy(true), Event::Ask {..}]));
}

#[test]
fn successful_completion_that_beats_cancellation_consumes_the_draft_once() {
    let mut peer = Peer::open(json!({"sessionId":"s"}));
    peer.drain();
    let prompt = peer.prompt();
    peer.action(Action::Cancel);
    assert_eq!(peer.call()["method"], "session/cancel");
    peer.answer(&prompt, json!({"stopReason":"end_turn"}));
    peer.answer(&prompt, json!({"stopReason":"cancelled"}));
    assert!(matches!(peer.drain().as_slice(), [Event::SendAccepted, Event::Busy(true), Event::Busy(false)]));
}

#[test]
fn usage_snapshots_report_only_observed_session_metrics() {
    let mut peer = Peer::new();
    let open = peer.start();
    let snapshot = json!({"sessionUpdate":"usage_update","used":19173,"size":500000,
        "cost":{"amount":0.038675999999999995,"currency":"USD"}});
    peer.update("s", snapshot);
    peer.update("other", json!({"sessionUpdate":"usage_update","used":72}));
    peer.update("s", json!({"sessionUpdate":"usage_update","cost":{"amount":0,"currency":"USD"}}));
    peer.answer(&open, json!({"sessionId":"s"}));
    peer.update("other", json!({"sessionUpdate":"usage_update","used":81}));
    let events = peer.drain();
    let snapshots: Vec<_> = events.iter().filter_map(|event| match event {
        Event::ContextUsage { used, total } => Some((*used, *total)),
        _ => None,
    }).collect();
    assert_eq!(snapshots, [(Some(19173), Some(500000))]);
    let mut usage = events.iter().filter_map(|e| match e {
        Event::Text {
            kind: Kind::Usage,
            key,
            text,
            append: false,
        } => Some((key, text)),
        _ => None,
    });
    let (key, text) = usage.next().unwrap();
    assert_eq!(text, "19.173 / 500.000 tokens · US$ 0,0387");
    let (cost_key, cost_text) = usage.next().unwrap();
    assert_eq!(cost_key, key);
    assert_eq!(cost_text, "US$ 0,00");
    assert!(usage.next().is_none());

    for (fields, expected, context) in [
        (json!({"used":1}), "Contexto em uso: 1 token", Some((Some(1), None))),
        (json!({"size":500000}), "Janela de contexto: 500.000 tokens", Some((None, Some(500000)))),
        (json!({"used":0,"size":100}), "0 / 100 tokens", Some((Some(0), Some(100)))),
        (json!({"cost":{"amount":0,"currency":"USD"}}), "US$ 0,00", None),
        (
            json!({"cost":{"amount":0.0000001,"currency":"BRL"}}),
            "< R$ 0,0001",
            None,
        ),
        (
            json!({"cost":{"amount":1500.506,"currency":"CAD"}}),
            "CAD 1.500,51",
            None,
        ),
    ] {
        let mut update = fields;
        update["sessionUpdate"] = json!("usage_update");
        peer.update("other", update.clone());
        peer.update("s", update);
        let events = peer.drain();
        let (first, rest) = events.split_first().unwrap();
        assert!(matches!(first, Event::Text {
            kind: Kind::Usage, key: updated, text, append: false,
        } if updated == key && text == expected));
        match context {
            Some(snapshot) => assert!(matches!(rest, [Event::ContextUsage { used, total }]
                if (*used, *total) == snapshot)),
            None => assert!(rest.is_empty()),
        }
    }
    peer.update(
        "s",
        json!({"sessionUpdate":"usage_update","cost":{"amount":2}}),
    );
    assert!(peer.drain().is_empty());
}
