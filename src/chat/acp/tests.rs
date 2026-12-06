use super::*;
use async_channel::Receiver;
use crate::chat::prompt::mixed_fixture;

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
            assert_eq!(peer.call()["params"]["prompt"], json!([
                {"type":"text","text":"before"}, {"type":"image","mimeType":"image/png","data":"+/8="}, {"type":"text","text":"after"}
            ]));
        } else {
            assert!(peer.wire.test_frames().is_empty());
            assert!(matches!(peer.drain().as_slice(), [Event::Text { kind: Kind::Error, .. }, Event::Busy(false)]));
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
    let model = json!({"type":"select", "id":"model", "name":"Model", "currentValue":"a", "options":[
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
    peer.answer(&set, json!({"configOptions":[speed]}));
    assert_eq!(peer.call()["method"], "session/prompt");
    assert!(
        matches!(peer.drain().as_slice(), [Event::Options(s), Event::Busy(true)] if s.len()==1 && s[0].key=="fast")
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
    assert!(peer.drain().iter().any(|e| matches!(e, Event::Busy(false))));
    peer.prompt();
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
            ..
        },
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
        Event::Text { key: last, .. },
    ] = events.as_slice()
    else {
        panic!("unexpected updates: {events:?}");
    };
    assert_eq!(first, more);
    assert_ne!(first, last);
    assert_eq!(tool, patched);
    assert!(
        text.contains("Patch")
            && text.contains("a.rs")
            && text.contains("-before\n+after")
            && text.contains("saved")
    );
    assert!(!text.contains("old output"));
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
        matches!(peer.drain().as_slice(), [Event::Text {kind:Kind::Error,text,..}, Event::Busy(false)] if text.contains("provider offline"))
    );
    peer.prompt();
}

#[test]
fn usage_snapshots_report_only_observed_session_metrics() {
    let mut peer = Peer::new();
    let open = peer.start();
    let snapshot = json!({"sessionUpdate":"usage_update","used":19173,"size":500000,
        "cost":{"amount":0.038675999999999995,"currency":"USD"}});
    peer.update("s", snapshot);
    peer.answer(&open, json!({"sessionId":"s"}));
    peer.update("other", json!({"sessionUpdate":"usage_update","used":81}));
    let events = peer.drain();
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
    assert!(usage.next().is_none());

    for (fields, expected) in [
        (json!({"used":1}), "Contexto em uso: 1 token"),
        (json!({"size":500000}), "Janela de contexto: 500.000 tokens"),
        (json!({"used":0,"size":100}), "0 / 100 tokens"),
        (json!({"cost":{"amount":0,"currency":"USD"}}), "US$ 0,00"),
        (
            json!({"cost":{"amount":0.0000001,"currency":"BRL"}}),
            "< R$ 0,0001",
        ),
        (
            json!({"cost":{"amount":1500.506,"currency":"CAD"}}),
            "CAD 1.500,51",
        ),
    ] {
        let mut update = fields;
        update["sessionUpdate"] = json!("usage_update");
        peer.update("other", update.clone());
        peer.update("s", update);
        assert!(matches!(peer.drain().as_slice(), [Event::Text {
            kind: Kind::Usage, key: updated, text, append: false,
        }] if updated == key && text == expected));
    }
    peer.update(
        "s",
        json!({"sessionUpdate":"usage_update","cost":{"amount":2}}),
    );
    assert!(peer.drain().is_empty());
}
