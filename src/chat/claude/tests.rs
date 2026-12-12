mod progress;

use super::*;
use crate::chat::prompt::mixed_fixture;
use crate::quota::{Window, WindowKind};

fn driver() -> (Driver, Wire, async_channel::Receiver<Event>) {
    let (io, events) = Wire::test();
    (Driver::new(false), io, events)
}

fn success(id: &Value, data: Value) -> Value {
    json!({"type":"control_response","response":{"request_id":id,"subtype":"success","response":data}})
}

fn failure(id: &Value, error: &str) -> Value {
    json!({"type":"control_response","response":{"request_id":id,"subtype":"error","error":error}})
}

fn opening() -> (Driver, Wire, async_channel::Receiver<Event>, Value) {
    let (mut d, mut io, events) = driver();
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(success(&init["request_id"], json!({"models":[
        {"value":"small","resolvedModel":"native-small"},{"value":"large","resolvedModel":"native-large"}
    ],"current_permission_mode":"default"})), &mut io);
    let read = io.test_frames().pop().unwrap();
    (d, io, events, read)
}

fn initialized() -> (Driver, Wire, async_channel::Receiver<Event>) {
    let (mut d, mut io, events, read) = opening();
    d.frame(success(&read["request_id"], json!({"applied":{"model":"native-small"}})), &mut io);
    while events.try_recv().is_ok() {}
    (d, io, events)
}

fn set(key: &str, value: &str) -> Action {
    Action::Set { key: key.into(), value: value.into() }
}

fn events(rx: &async_channel::Receiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

#[test]
fn only_an_exact_claude_session_uuid_can_be_passed_to_resume() {
    assert!(valid_session_id("5b3f2c1a-8d4e-4f6b-9a7c-2e1d0f9b8a6c"));
    for id in ["", "--continue", "--dangerously-skip-permissions", "session name", "5b3f2c1a-8d4e-4f6b-9a7c-2e1d0f9b8a6z"] {
        assert!(!valid_session_id(id));
    }
}

#[test]
fn only_top_level_init_or_result_binds_the_conversation() {
    let id = "5b3f2c1a-8d4e-4f6b-9a7c-2e1d0f9b8a6c";
    for source in [json!({"type":"system","subtype":"init","session_id":id}),
                   json!({"type":"result","subtype":"success","session_id":id})] {
        let (mut d, mut io, _rx) = initialized();
        d.action(Action::Send("first".into()), &mut io);
        io.test_frames();
        d.frame(json!({"type":"system","subtype":"init","parent_tool_use_id":"tool","session_id":"child"}), &mut io);
        d.frame(json!({"type":"result","agent_id":"child","session_id":"child"}), &mut io);
        assert_eq!(io.session_id(), None);
        d.frame(source, &mut io);
        assert_eq!(io.session_id(), Some(id));
        if d.busy {
            d.frame(json!({"type":"result","subtype":"success","session_id":id}), &mut io);
        }
        d.action(Action::Send("continue".into()), &mut io);
        assert_eq!(io.test_frames()[0]["session_id"], id);
    }
}

#[test]
fn claude_cannot_silently_substitute_a_new_session_after_the_handshake() {
    for frame in [
        json!({"type":"system","subtype":"init","session_id":"other"}),
        json!({"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found"]}),
    ] {
        let (mut d, mut io, rx) = driver();
        io.session_id.set("saved".into()).unwrap();
        d.start(&mut io);
        let init = io.test_frames().pop().unwrap();
        d.frame(success(&init["request_id"], json!({})), &mut io);
        d.frame(frame, &mut io);
        assert!(matches!(events(&rx).last(), Some(Event::Closed(_))));
        assert_eq!(io.session_id(), Some("saved"));
    }
}

#[test]
fn prompt_waits_for_all_settings_and_model_readback_before_acceptance() {
    let (mut d, mut io, rx, bootstrap) = opening();
    d.action(set("permission", "plan"), &mut io);
    d.action(set("model", "large"), &mut io);
    d.action(Action::Send("plan this".into()), &mut io);
    assert!(io.test_frames().is_empty());
    d.frame(success(&bootstrap["request_id"], json!({"applied":{"model":"native-small"}})), &mut io);
    let frames = io.test_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["request"], json!({"subtype":"set_permission_mode","mode":"plan"}));
    d.frame(success(&frames[0]["request_id"], json!({"mode":"plan"})), &mut io);
    let frames = io.test_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["request"], json!({"subtype":"set_model","model":"large"}));
    d.frame(success(&frames[0]["request_id"], json!({})), &mut io);
    let frames = io.test_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["request"], json!({"subtype":"get_settings"}));
    assert!(!events(&rx).iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
    d.frame(success(&frames[0]["request_id"], json!({"applied":{"model":"native-large"}})), &mut io);
    assert_eq!(io.test_frames()[0]["message"]["content"], "plan this");
    assert!(matches!(events(&rx).as_slice(), [.., Event::SendAccepted, Event::Busy(true)]));
}

#[test]
fn failed_or_overridden_settings_never_release_the_queued_prompt() {
    for (key, value, reply, readback) in [
        ("permission", "plan", None, None),
        ("permission", "plan", Some(json!({"mode":"default"})), None),
        ("model", "large", Some(json!({"model":"native-small"})), None),
        ("model", "large", Some(json!({})), Some(Ok(json!({"applied":{"model":"native-small"}})))),
        ("model", "large", Some(json!({})), Some(Ok(json!({})))),
        ("model", "large", Some(json!({})), Some(Err("unavailable"))),
    ] {
        let (mut d, mut io, rx) = initialized();
        d.action(set(key, value), &mut io);
        let first = io.test_frames().pop().unwrap();
        d.action(set("thinking", "1024"), &mut io);
        d.action(Action::Send("only if applied".into()), &mut io);
        let id = &first["request_id"];
        d.frame(reply.map_or_else(|| failure(id, "policy"), |data| success(id, data)), &mut io);
        if let Some(data) = readback {
            let read = io.test_frames().pop().unwrap();
            assert_eq!(read["request"]["subtype"], "get_settings");
            let id = &read["request_id"];
            d.frame(data.map_or_else(|error| failure(id, error), |data| success(id, data)), &mut io);
        }
        let frames = io.test_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["request"]["subtype"], "set_max_thinking_tokens");
        d.frame(success(&frames[0]["request_id"], json!({})), &mut io);
        assert!(io.test_frames().is_empty());
        let result = events(&rx);
        assert_eq!(result.iter().filter(|e| matches!(e, Event::SendRejected)).count(), 1);
        assert!(result.iter().any(|e| matches!(e, Event::Text { kind: Kind::Error, .. })));
        assert!(!result.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
    }
}

#[test]
fn unsolicited_permission_override_during_another_write_blocks_the_prompt() {
    let (mut d, mut io, rx) = initialized();
    d.action(set("permission", "plan"), &mut io);
    d.action(set("thinking", "1024"), &mut io);
    d.action(Action::Send("only plan".into()), &mut io);
    let change = io.test_frames().pop().unwrap();
    d.frame(success(&change["request_id"], json!({})), &mut io);
    let thinking = io.test_frames().pop().unwrap();
    d.frame(json!({"type":"system","subtype":"status","permissionMode":"default"}), &mut io);
    d.frame(success(&thinking["request_id"], json!({})), &mut io);
    assert!(io.test_frames().is_empty());
    assert!(events(&rx).iter().any(|e| matches!(e, Event::SendRejected)));
}

#[test]
fn spontaneous_turn_rejects_a_waiting_send_without_accepting_it_even_after_result() {
    let (mut d, mut io, rx) = initialized();
    d.action(set("permission", "plan"), &mut io);
    let change = io.test_frames().pop().unwrap();
    d.action(Action::Send(mixed_fixture()), &mut io);
    d.frame(json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"background"}}}), &mut io);
    let result = events(&rx);
    assert!(result.iter().any(|e| matches!(e, Event::Busy(true))));
    assert!(result.iter().any(|e| matches!(e, Event::SendRejected)));
    assert!(!result.iter().any(|e| matches!(e, Event::SendAccepted)));
    d.action(Action::Send("already busy".into()), &mut io);
    let refused = events(&rx);
    assert!(refused.iter().any(|e| matches!(e, Event::SendRejected)));
    assert!(!refused.iter().any(|e| matches!(e, Event::SendAccepted)));
    d.frame(json!({"type":"result","subtype":"success","uuid":"background"}), &mut io);
    d.frame(success(&change["request_id"], json!({})), &mut io);
    assert!(io.test_frames().is_empty());
    assert!(!events(&rx).iter().any(|e| matches!(e, Event::SendAccepted)));
}

#[test]
fn rejected_interrupt_can_retry_and_a_late_reply_cannot_unlock_a_different_turn() {
    let (mut d, mut io, rx) = initialized();
    d.action(Action::Send("one".into()), &mut io);
    io.test_frames();
    d.action(Action::Cancel, &mut io);
    let interrupt = io.test_frames().pop().unwrap();
    events(&rx);
    d.frame(failure(&interrupt["request_id"], "still running"), &mut io);
    let result = events(&rx);
    assert!(result.iter().any(|e| matches!(e, Event::InterruptRejected)));
    assert!(!result.iter().any(|e| matches!(e, Event::Busy(false))));
    d.action(Action::Cancel, &mut io);
    let retry = io.test_frames().pop().unwrap();
    assert_eq!(retry["request"]["subtype"], "interrupt");
    d.frame(json!({"type":"result","subtype":"success","uuid":"one"}), &mut io);
    d.action(Action::Send("two".into()), &mut io);
    io.test_frames();
    d.action(Action::Cancel, &mut io);
    let active = io.test_frames().pop().unwrap();
    events(&rx);
    d.frame(failure(&retry["request_id"], "already done"), &mut io);
    d.action(Action::Cancel, &mut io);
    assert!(io.test_frames().is_empty());
    assert!(!events(&rx).iter().any(|e| matches!(e, Event::InterruptRejected)));
    d.frame(failure(&active["request_id"], "refused"), &mut io);
    d.frame(json!({"type":"result","subtype":"success","uuid":"two","result":"done"}), &mut io);
    assert!(events(&rx).iter().any(|e| matches!(e, Event::FinalAnswer(_))));
}

#[test]
fn cancelling_a_send_waiting_for_settings_never_writes_or_interrupts_a_turn() {
    let (mut d, mut io, rx) = initialized();
    d.action(set("permission", "plan"), &mut io);
    let change = io.test_frames().pop().unwrap();
    d.action(Action::Send("wait for plan".into()), &mut io);
    d.action(Action::Cancel, &mut io);
    assert!(io.test_frames().is_empty());
    let result = events(&rx);
    assert_eq!(result.iter().filter(|e| matches!(e, Event::SendRejected)).count(), 1);
    d.frame(success(&change["request_id"], json!({"mode":"plan"})), &mut io);
    assert!(io.test_frames().is_empty());
    assert!(!events(&rx).iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
    d.action(Action::Send("new attempt".into()), &mut io);
    assert_eq!(io.test_frames()[0]["message"]["content"], "new attempt");
}

#[test]
fn a_failed_pipe_write_is_not_a_sent_turn() {
    let (mut d, _, _) = initialized();
    let (tx, rx) = async_channel::unbounded();
    let mut io = Wire::new(std::io::Cursor::new([0_u8; 1]), tx, Default::default());
    d.action(Action::Send("not written".into()), &mut io);
    let result = events(&rx);
    assert!(result.iter().any(|e| matches!(e, Event::SendRejected)));
    assert!(result.iter().any(|e| matches!(e, Event::Text { kind: Kind::Error, .. })));
    assert!(!result.iter().any(|e| matches!(e, Event::SendAccepted | Event::Busy(true))));
}

#[test]
fn a_refusal_before_send_dispatch_survives_an_unrelated_success() {
    let (mut d, mut io, rx) = initialized();
    d.action(set("permission", "plan"), &mut io);
    let change = io.test_frames().pop().unwrap();
    d.frame(json!({"type":"system","subtype":"status","permissionMode":"default"}), &mut io);
    d.frame(success(&change["request_id"], json!({})), &mut io);
    d.action(set("thinking", "0"), &mut io);
    let thinking = io.test_frames().pop().unwrap();
    d.frame(success(&thinking["request_id"], json!({})), &mut io);
    d.action(Action::Send("only in plan".into()), &mut io);
    assert!(io.test_frames().is_empty());
    assert!(events(&rx).iter().any(|e| matches!(e, Event::SendRejected)));
    d.action(Action::Send("retry in displayed mode".into()), &mut io);
    assert_eq!(io.test_frames()[0]["message"]["content"], "retry in displayed mode");
}

#[test]
fn command_snapshots_preserve_descriptions_and_dispatch_the_selected_sdk_name() {
    let (mut d, mut io, events) = driver();
    let commands = || std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
        Event::Commands(commands) => Some(commands),
        _ => None,
    });
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(success(&init["request_id"], json!({"commands":[
        {"name":"compact","description":"Compact history"},
        {"name":"org:review","description":"Review this project"},
        {"name":"server:check (MCP)","description":null,"argumentHint":"repo"},
        {"name":"bad name"}, {"name":false}
    ]})), &mut io);
    let available = commands().unwrap();
    assert_eq!(available.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["compact", "org:review", "server:check"]);
    assert_eq!(available[2].description, "repo");
    io.test_frames(); // No configuration change depends on the bootstrap read.
    d.action(Action::Send(format!("{} main", available[1].invocation).into()), &mut io);
    let outbound = io.test_frames().pop().unwrap();
    assert_eq!(outbound["type"], "user");
    assert_eq!(outbound["message"], json!({"role":"user","content":"/org:review main"}));

    let system = json!({"type":"system","subtype":"init",
        "slash_commands":["compact","exit"], "skills":["compact","skill-only",false],
        "terminal_slash_commands":["exit"]});
    d.frame(system.clone(), &mut io);
    let available = commands().unwrap();
    assert_eq!(available.iter().map(|c| (c.invocation.as_str(), c.description.as_str())).collect::<Vec<_>>(),
        [("/compact","Compact history"), ("/skill-only","")]);
    d.frame(system, &mut io);
    d.frame(json!({"type":"system","subtype":"commands_changed","commands":"invalid"}), &mut io);
    d.frame(json!({"type":"system","subtype":"commands_changed","parent_tool_use_id":"subagent","commands":[]}), &mut io);
    assert!(commands().is_none());
    d.frame(json!({"type":"system","subtype":"init","slash_commands":["compact"]}), &mut io);
    let available = commands().unwrap();
    assert!(matches!(available.as_slice(), [command] if command.name == "compact"));
    d.frame(json!({"type":"system","subtype":"commands_changed","commands":[
        {"name":"inspect","description":"Shadowed"}, {"name":"inspect","description":"Built-in","builtin":true}
    ]}), &mut io);
    let available = commands().unwrap();
    assert_eq!(available.iter().map(|c| (c.invocation.as_str(), c.description.as_str())).collect::<Vec<_>>(),
        [("/inspect","Built-in")]);
    d.frame(json!({"type":"system","subtype":"commands_changed","commands":[]}), &mut io);
    assert!(commands().unwrap().is_empty());
}

#[test]
fn refused_native_permission_mode_closes_full_chat_before_ready() {
    let mut d = Driver::new(true);
    let (mut io, events) = Wire::test();
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(success(&init["request_id"], json!({"current_permission_mode":"plan"})), &mut io);
    assert!(matches!(events.try_recv(), Ok(Event::Closed(message)) if message.contains("acesso total")));
    assert!(!io.ready);
}

#[test]
fn inline_image_reaches_user_message_in_order() {
    let (mut d, mut io, _events) = driver();
    d.ready = true;
    d.action(Action::Send(mixed_fixture()), &mut io);
    assert_eq!(
        io.test_frames()[0]["message"]["content"],
        json!([
            {"type":"text","text":"before"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"+/8="}},
            {"type":"text","text":"after"}
        ])
    );
}

#[test]
fn effort_uses_active_model_capabilities_and_reports_the_applied_level() {
    let (mut d, mut io, events) = driver();
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(success(&init["request_id"], json!({"models":[
        {"value":"a","resolvedModel":"claude-a","displayName":"A","supportedEffortLevels":["low","max"]},
        {"value":"b","displayName":"B","supportsEffort":false}]
    })), &mut io);
    let read = io.test_frames().pop().unwrap();
    d.frame(
        success(
            &read["request_id"],
            json!({"applied":{"model":"claude-a","effort":"low"}}),
        ),
        &mut io,
    );
    let settings = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            Event::Options(s) => Some(s),
            _ => None,
        })
        .last()
        .unwrap();
    let effort = settings.iter().find(|s| s.key == "effort").unwrap();
    assert_eq!(effort.value, "low");
    assert_eq!(
        effort
            .choices
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["low", "max"]
    );
    d.action(
        Action::Set {
            key: "effort".into(),
            value: "high".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
    d.action(
        Action::Set {
            key: "effort".into(),
            value: "max".into(),
        },
        &mut io,
    );
    let change = io.test_frames().pop().unwrap();
    assert_eq!(
        change["request"],
        json!({"subtype":"apply_flag_settings","settings":{"effortLevel":"max"}})
    );
    d.frame(success(&change["request_id"], json!({})), &mut io);
    let read = io.test_frames().pop().unwrap();
    d.frame(
        success(
            &read["request_id"],
            json!({"applied":{"model":"claude-a","effort":"low"}}),
        ),
        &mut io,
    );
    let latest = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            Event::Options(s) => Some(s),
            _ => None,
        })
        .last()
        .unwrap();
    assert_eq!(
        latest.iter().find(|s| s.key == "effort").unwrap().value,
        "low"
    );
}

fn fast_value(events: &async_channel::Receiver<Event>) -> Option<String> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            Event::Options(settings) => Some(settings),
            _ => None,
        })
        .last()
        .expect("provider settings snapshot")
        .into_iter()
        .find(|s| s.key == "fastMode")
        .map(|s| s.value)
}

fn fast_action(value: &str) -> Action {
    Action::Set { key: "fastMode".into(), value: value.into() }
}

#[test]
fn fast_is_opt_in_and_checks_the_native_session_flag_after_each_change() {
    let (mut d, mut io, events) = driver();
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(success(&init["request_id"], json!({
        "models":[{"value":"alias","resolvedModel":"native","supportsFastMode":true}],
        "fast_mode_state":"off","fast_mode_disabled_reason":"sdk_opt_in_required"
    })), &mut io);
    let frames = io.test_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["request"], json!({"subtype":"get_settings"}));
    d.frame(success(&frames[0]["request_id"], json!({
        "applied":{"model":"native"},"effective":{"fastMode":true}
    })), &mut io);
    assert_eq!(fast_value(&events).as_deref(), Some("off"));
    for (value, effective) in [("on", true), ("off", false), ("on", false)] {
        d.action(fast_action(value), &mut io);
        let change = io.test_frames().pop().unwrap();
        assert_eq!(change["request"], json!({
            "subtype":"apply_flag_settings","settings":{"fastMode":value == "on"}
        }));
        d.frame(success(&change["request_id"], json!({})), &mut io);
        let read = io.test_frames().pop().unwrap();
        d.frame(success(&read["request_id"], json!({"effective":{"fastMode":effective}})), &mut io);
        assert_eq!(fast_value(&events).as_deref(), Some(if effective { "on" } else { "off" }));
    }
    d.action(fast_action("on"), &mut io);
    let change = io.test_frames().pop().unwrap();
    d.frame(json!({"type":"control_response","response":{
        "request_id":change["request_id"],"subtype":"error","error":"rejected"
    }}), &mut io);
    assert_eq!(fast_value(&events).as_deref(), Some("off"));
    assert!(io.test_frames().is_empty());
}

#[test]
fn fast_requires_both_model_support_and_an_unblocked_session_report() {
    let (mut d, mut io, events) = driver();
    d.options.initialize(json!({"models":[
        {"value":"eligible","supportsFastMode":true},
        {"value":"unknown"},{"value":"ineligible","supportsFastMode":false}
    ]}));
    for (model, report) in [
        ("eligible", json!({})),
        ("unknown", json!({"fast_mode_state":"off"})),
        ("ineligible", json!({"fast_mode_state":"on"})),
        ("eligible", json!({"fast_mode_state":"off","fast_mode_disabled_reason":"preference"})),
        ("eligible", json!({"fast_mode_state":"off","fast_mode_disabled_reason":"future_blocker"})),
    ] {
        let mut init = report;
        init["type"] = json!("system");
        init["subtype"] = json!("init");
        init["model"] = json!(model);
        d.frame(init, &mut io);
        d.action(fast_action("on"), &mut io);
        assert!(io.test_frames().is_empty());
    }
    assert!(fast_value(&events).is_none());

    d.frame(json!({"type":"system","subtype":"init","model":"eligible","fast_mode_state":"on"}), &mut io);
    assert_eq!(fast_value(&events).as_deref(), Some("on"));
    d.frame(json!({"type":"system","subtype":"init","model":"unknown","fast_mode_state":"off",
        "parent_tool_use_id":"subagent"}), &mut io);
    d.frame(json!({"type":"result","subtype":"success","fast_mode_state":"cooldown"}), &mut io);
    assert_eq!(fast_value(&events).as_deref(), Some("on"));
    d.frame(json!({"type":"result","subtype":"success","fast_mode_state":"off","fast_mode_disabled_reason":"free"}), &mut io);
    assert!(fast_value(&events).is_none());
    d.action(fast_action("on"), &mut io);
    assert!(io.test_frames().is_empty());

    d.frame(json!({"type":"system","subtype":"init","model":"eligible","fast_mode_state":"off"}), &mut io);
    d.action(fast_action("on"), &mut io);
    let change = io.test_frames().pop().unwrap();
    d.frame(json!({"type":"control_response","response":{
        "request_id":change["request_id"],"subtype":"error",
        "error":"Unsupported control request subtype: apply_flag_settings"
    }}), &mut io);
    assert!(fast_value(&events).is_none());
    d.action(fast_action("on"), &mut io);
    assert!(io.test_frames().is_empty());
}

#[test]
fn permission_is_scoped_to_the_displayed_request_and_cannot_be_replayed() {
    let (mut d, mut io, events) = driver();
    let ask = |id: &str, path: &str| {
        json!({"type":"control_request","request_id":id,"request":{
        "subtype":"can_use_tool","tool_name":"Read","input":{"file_path":path},"tool_use_id":"tool1"}})
    };
    let ui_id = || {
        std::iter::from_fn(|| events.try_recv().ok())
            .find_map(|e| match e {
                Event::Ask { id, .. } => Some(id),
                _ => None,
            })
            .unwrap()
    };
    d.frame(ask("one", "file-a"), &mut io);
    let stale = ui_id();
    assert!(io.test_frames().is_empty());
    d.frame(
        json!({"type":"control_cancel_request","request_id":"one"}),
        &mut io,
    );
    d.frame(ask("two", "file-b"), &mut io);
    let current = ui_id();
    d.action(
        Action::Reply {
            id: stale,
            choice: "allow".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
    d.action(
        Action::Reply {
            id: current.clone(),
            choice: "allow".into(),
        },
        &mut io,
    );
    let reply = io.test_frames().pop().unwrap();
    assert_eq!(reply["response"]["request_id"], "two");
    assert_eq!(
        reply["response"]["response"],
        json!({"behavior":"allow","updatedInput":{"file_path":"file-b"}})
    );
    d.action(
        Action::Reply {
            id: current,
            choice: "allow".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
}

fn session_question(suggestions: &Value) -> Value {
    json!({"type":"control_request","request_id":"check","request":{
        "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git status"},
        "permission_suggestions":suggestions
    }})
}

#[test]
fn session_grant_returns_only_displayed_native_rules_and_never_answers_another_prompt() {
    let (mut d, mut io, events) = driver();
    let updates = json!([{"type":"addRules","destination":"session","behavior":"allow",
        "rules":[{"toolName":"Bash","ruleContent":"git status:*"},{"toolName":"Bash","ruleContent":"git diff:*"}]}]);
    d.frame(session_question(&updates), &mut io);
    let Event::Ask { id, title, choices } = events.try_recv().unwrap() else { panic!() };
    assert!(title.contains("git status:*") && title.contains("git diff:*"));
    assert!(choices.iter().any(|c| c.id == "session" && c.label == "Permitir nesta sessão"));
    d.action(Action::Reply { id: id.clone(), choice: "session".into() }, &mut io);
    assert_eq!(io.test_frames(), [success(&json!("check"), json!({
        "behavior":"allow","updatedInput":{"command":"git status"},"updatedPermissions":updates
    }))]);

    d.frame(session_question(&updates), &mut io);
    let Event::Ask { id: next, .. } = events.try_recv().unwrap() else { panic!() };
    d.action(Action::Reply { id, choice: "session".into() }, &mut io);
    assert!(io.test_frames().is_empty());
    d.action(Action::Reply { id: next, choice: "allow".into() }, &mut io);
    assert_eq!(io.test_frames(), [success(&json!("check"), json!({
        "behavior":"allow","updatedInput":{"command":"git status"}
    }))]);
}

#[test]
fn persistent_mixed_and_malformed_updates_cannot_be_granted_even_by_a_forged_session_click() {
    let (mut d, mut io, events) = driver();
    let valid = json!({"type":"addRules","destination":"session","behavior":"allow","rules":[{"toolName":"Bash"}]});
    for (key, bad) in [
        ("destination", json!("localSettings")), ("destination", json!("userSettings")),
        ("destination", json!("projectSettings")), ("destination", Value::Null),
        ("behavior", json!("ask")), ("behavior", json!("deny")), ("type", json!("replaceRules")),
        ("type", json!("setMode")), ("rules", json!([])), ("rules", json!([{"toolName":"Edit"}])),
        ("rules", json!([{"toolName":"Bash","ruleContent":null}])),
        ("rules", json!([{"toolName":"Bash","unknown":"constraint"}])),
    ] {
        let mut other = valid.clone();
        other[key] = bad;
        d.frame(session_question(&json!([valid, other])), &mut io);
        let Event::Ask { id, choices, .. } = events.try_recv().unwrap() else { panic!() };
        assert!(!choices.iter().any(|c| c.id == "session"));
        d.action(Action::Reply { id, choice: "session".into() }, &mut io);
        let frame = io.test_frames().remove(0);
        let response = &frame["response"]["response"];
        assert_eq!(response["behavior"], "deny");
        assert!(response.get("updatedPermissions").is_none());
    }
}

#[test]
fn write_permission_shows_literal_file_and_approves_only_the_original_input() {
    let (mut d, mut io, events) = driver();
    let path = r"C:\site\index.html";
    let html = "<article class=\"featured\">\n  Olá!\n</article>\n".repeat(1024);
    let input = json!({"file_path":path,"content":html,"extra":{"overwrite":false}});
    d.frame(
        json!({"type":"control_request","request_id":"write-7","request":{
            "subtype":"can_use_tool","tool_name":"Write","input":input,
            "description":"Update homepage","blocked_path":"private","decision_reason":"Outside workspace"
        }}),
        &mut io,
    );
    let (id, title) = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|event| match event {
            Event::Ask { id, title, .. } => Some((id, title)),
            _ => None,
        })
        .unwrap();
    let (summary, details) = title.split_once('\n').unwrap();
    assert_eq!(summary, format!("Gravar {path}?"));
    assert!(details.contains(&format!("Arquivo: {path}")));
    assert!(details.contains(&format!("Conteúdo:\n{html}")));
    for field in [
        "extra:",
        "\"overwrite\": false",
        "Update homepage",
        "private",
        "Outside workspace",
    ] {
        assert!(details.contains(field), "{field}");
    }
    d.action(
        Action::Reply {
            id,
            choice: "allow".into(),
        },
        &mut io,
    );
    assert_eq!(
        io.test_frames(),
        vec![success(
            &json!("write-7"),
            json!({"behavior":"allow","updatedInput":input})
        )]
    );
}

#[test]
fn bash_permission_shows_the_full_command_not_just_its_description() {
    let (mut d, mut io, events) = driver();
    let command = "pwd\nprintf '%s\\n' \"$HOME\"";
    d.frame(
        json!({"type":"control_request","request_id":"shell","request":{
            "subtype":"can_use_tool","tool_name":"Bash",
            "input":{"command":command,"description":"Show directory","run_in_background":true}
        }}),
        &mut io,
    );
    let title = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|event| match event {
            Event::Ask { title, .. } => Some(title),
            _ => None,
        })
        .unwrap();
    let (summary, details) = title.split_once('\n').unwrap();
    assert_eq!(summary, "Executar pwd…?");
    assert!(details.contains(&format!("Comando:\n{command}")));
    assert!(details.contains("run_in_background: true"));
}

#[test]
fn partial_and_per_block_snapshots_do_not_duplicate_or_overwrite_other_blocks() {
    let (mut d, mut io, events) = driver();
    let start = json!({"type":"message_start","message":{"id":"msg1"}});
    d.frame(json!({"type":"stream_event","event":start}), &mut io);
    for (index, tag, field, text) in [
        (0, "thinking", "thinking", "Reason"),
        (1, "text", "text", "Hello"),
    ] {
        let start = json!({"type":"content_block_start","index":index,"content_block":{"type":tag, (field):""}});
        let delta = json!({"type":"content_block_delta","index":index,"delta":{"type":format!("{tag}_delta"), (field):text}});
        d.frame(json!({"type":"stream_event","event":start}), &mut io);
        d.frame(json!({"type":"stream_event","event":delta}), &mut io);
        d.frame(json!({"type":"assistant","message":{"id":"msg1","content":[{"type":tag,(field):text}]}}), &mut io);
    }
    d.frame(
        json!({"type":"result","subtype":"success","result":"Hello","usage":{"input_tokens":19173,"output_tokens":42}}),
        &mut io,
    );
    let mut rows = HashMap::<String, (Kind, String)>::new();
    let mut ended = false;
    while let Ok(e) = events.try_recv() {
        match e {
            Event::Text {
                key,
                kind,
                text,
                append,
            } => {
                let row = rows.entry(key).or_insert_with(|| (kind, String::new()));
                if !append {
                    row.1.clear();
                }
                row.1.push_str(&text);
            }
            Event::Busy(false) => ended = true,
            _ => {}
        }
    }
    assert!(ended);
    assert_eq!(rows.len(), 3);
    assert!(
        rows.values()
            .any(|(k, s)| *k == Kind::Usage && s == "Tokens · entrada: 19.173 · saída: 42")
    );
    assert!(
        rows.values()
            .any(|(k, s)| *k == Kind::Thought && s == "Reason")
    );
    assert!(
        rows.values()
            .any(|(k, s)| *k == Kind::Assistant && s == "Hello")
    );
}

#[test]
fn interruption_does_not_approve_an_outstanding_request_or_end_the_session() {
    let (mut d, mut io, events) = driver();
    d.start(&mut io);
    let init = io.test_frames().pop().unwrap();
    d.frame(success(&init["request_id"], json!({})), &mut io);
    io.test_frames();
    d.action(Action::Send("first".into()), &mut io);
    assert_eq!(io.test_frames()[0]["message"]["content"], "first");
    d.frame(
        json!({"type":"control_request","request_id":"p","request":{
        "subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a","content":"b"}}}),
        &mut io,
    );
    let ui = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|e| match e {
            Event::Ask { id, .. } => Some(id),
            _ => None,
        })
        .unwrap();
    d.action(Action::Cancel, &mut io);
    let sent = io.test_frames();
    assert_eq!(sent[0]["request"]["subtype"], "interrupt");
    assert_eq!(sent[1]["response"]["response"]["behavior"], "deny");
    d.action(
        Action::Reply {
            id: ui,
            choice: "allow".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
    d.frame(success(&sent[0]["request_id"], json!({})), &mut io);
    d.frame(
        json!({"type":"result","subtype":"success","terminal_reason":"aborted_tools"}),
        &mut io,
    );
    d.action(Action::Send("follow-up".into()), &mut io);
    assert_eq!(io.test_frames()[0]["message"]["content"], "follow-up");
}

#[test]
fn successful_results_select_top_level_text_or_supply_a_distinct_final_answer() {
    let (mut d, mut io, events) = driver();
    d.ready = true;
    let say = |id: &str, parent: Option<&str>, text: &str| json!({"type":"assistant",
        "parent_tool_use_id":parent,"message":{"id":id,"content":[{"type":"text","text":text}]}});
    let result = |id: &str, body: Option<&str>| json!({"type":"result","subtype":"success","uuid":id,"result":body});
    for (id, body, expected_key) in [
        ("a", Some("top"), "claude:block:main:0"),
        ("b", Some("distinct result"), "claude:result:b"),
        ("c", None, "claude:block:main:0"),
    ] {
        d.action(Action::Send("question".into()), &mut io);
        d.frame(say("main", None, "top"), &mut io);
        d.frame(say("nested", Some("tool"), "child"), &mut io);
        if id != "a" {
            d.frame(result("a", Some("top")), &mut io);
        }
        d.frame(result(id, body), &mut io);
        d.frame(result(id, body), &mut io);
        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let markers: Vec<_> = events.iter().filter_map(|e| match e {
            Event::FinalAnswer(key) => Some(key.as_str()),
            _ => None,
        }).collect();
        assert_eq!(markers, [expected_key]);
        assert_eq!(events.iter().filter(|e| matches!(e, Event::TurnFinished)).count(), 1);
        assert!(matches!(events.last(), Some(Event::Busy(false))));
        assert!(events.iter().any(|e| matches!(e, Event::Text {kind:Kind::Assistant,key,text,..}
            if key == expected_key && text == body.unwrap_or("top"))));
    }
}

#[test]
fn nested_only_cancelled_aborted_and_failed_results_never_promote_partial_text() {
    let (mut d, mut io, events) = driver();
    d.ready = true;
    for (nested, cancel, result) in [
        (true, false, json!({"subtype":"success"})),
        (false, true, json!({"subtype":"success","result":"partial"})),
        (false, false, json!({"subtype":"success","result":"partial","terminal_reason":"aborted_streaming"})),
        (false, false, json!({"subtype":"success","result":"partial","stop_reason":"max_tokens"})),
        (false, false, json!({"subtype":"success","is_error":true,"result":"partial"})),
    ] {
        d.action(Action::Send("question".into()), &mut io);
        d.frame(json!({"type":"assistant","parent_tool_use_id":nested.then_some("tool"),
            "message":{"content":[{"type":"text","text":"partial"}]}}), &mut io);
        if cancel {
            d.action(Action::Cancel, &mut io);
        }
        let interrupted = cancel || result["terminal_reason"] == "aborted_streaming";
        let failed = result["is_error"] == true || result["stop_reason"] == "max_tokens";
        let mut frame = result;
        frame["type"] = json!("result");
        d.frame(frame, &mut io);
        let batch: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert!(!batch.iter().any(|e| matches!(e, Event::FinalAnswer(_))));
        assert_eq!(batch.iter().filter(|e| matches!(e, Event::TurnFinished)).count(),
            usize::from(!interrupted && !failed));
        assert_eq!(batch.iter().filter(|e| matches!(e, Event::TurnFailed)).count(), usize::from(failed));
    }
}

#[test]
fn clarifying_questions_return_the_actual_answers_in_one_response() {
    let (mut d, mut io, events) = driver();
    d.frame(json!({"type":"control_request","request_id":"questions","request":{
        "subtype":"can_use_tool","tool_name":"AskUserQuestion","requires_user_interaction":true,"input":{"questions":[
            {"question":"Which?","options":[{"label":"A"},{"label":"B"}],"multiSelect":false},
            {"question":"Extras?","options":[{"label":"C"},{"label":"D"}],"multiSelect":true}
        ]}}}), &mut io);
    let next_ask = || {
        std::iter::from_fn(|| events.try_recv().ok())
            .find_map(|e| match e {
                Event::Ask { id, .. } => Some(id),
                _ => None,
            })
            .unwrap()
    };
    d.action(
        Action::Reply {
            id: next_ask(),
            choice: "item:1".into(),
        },
        &mut io,
    );
    assert!(io.test_frames().is_empty());
    d.action(
        Action::Reply {
            id: next_ask(),
            choice: "C, D".into(),
        },
        &mut io,
    );
    let answer = io.test_frames().pop().unwrap();
    assert_eq!(answer["response"]["request_id"], "questions");
    assert_eq!(
        answer["response"]["response"]["updatedInput"]["answers"],
        json!({"Which?":"B","Extras?":"C, D"})
    );
}

#[test]
fn tool_results_preserve_text_without_rendering_binary_data_and_api_errors_remain_visible() {
    let (mut d, mut io, events) = driver();
    d.frame(json!({"type":"user","uuid":"tool-output","message":{"content":[{
        "type":"tool_result","tool_use_id":"read1","content":[
            {"type":"text","text":"preview follows"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"BINARY_PAYLOAD"}}
        ]
    }]}}), &mut io);
    d.frame(json!({"type":"result","subtype":"success","is_error":true,"errors":[],"result":"Rate limit exceeded","total_cost_usd":0}), &mut io);
    let mut tool = String::new();
    let mut error = String::new();
    let mut usage = String::new();
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Text {
                kind: Kind::Tool,
                text,
                ..
            } => tool = text,
            Event::Text {
                kind: Kind::Error,
                text,
                ..
            } => error = text,
            Event::Text {
                kind: Kind::Usage,
                text,
                ..
            } => usage = text,
            _ => {}
        }
    }
    assert!(
        tool.contains("read1") && tool.contains("preview follows") && tool.contains("image/png")
    );
    assert!(!tool.contains("BINARY_PAYLOAD"));
    assert_eq!(error, "Rate limit exceeded");
    assert_eq!(usage, "US$ 0,00");
}

fn context_events(events: &async_channel::Receiver<Event>) -> Vec<(Option<u64>, Option<u64>)> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            Event::ContextUsage { used, total } => Some((used, total)),
            _ => None,
        })
        .collect()
}

#[test]
fn context_uses_latest_main_request_and_only_its_models_capacity() {
    let (mut d, mut io, events) = driver();
    let message = |model, input| json!({
        "model":model, "usage":{"input_tokens":input, "cache_read_input_tokens":100,
        "cache_creation_input_tokens":50, "output_tokens":99}
    });
    let result = json!({"type":"result","usage":{"input_tokens":60000},"modelUsage":{
        "a":{"contextWindow":8000,"inputTokens":50000}, "b":{"contextWindow":16000}}});
    d.frame(json!({"type":"stream_event","event":{"type":"message_start","message":message("a", 10)}}), &mut io);
    d.frame(json!({"type":"assistant","message":message("a", 5)}), &mut io);
    d.frame(json!({"type":"assistant","parent_tool_use_id":"nested","message":message("b", 500)}), &mut io);
    d.frame(json!({"type":"assistant","agent_id":"child","message":message("b", 500)}), &mut io);
    d.frame(result.clone(), &mut io);
    d.frame(json!({"type":"assistant","message":message("b", 2)}), &mut io);
    d.frame(result, &mut io);
    assert_eq!(context_events(&events), [
        (Some(160), None), (Some(155), None), (Some(155), Some(8000)),
        (Some(152), None), (Some(152), Some(16000)),
    ]);
}

#[test]
fn missing_api_counts_yield_only_an_identified_window_not_a_billing_total() {
    let (mut d, mut io, events) = driver();
    let result = json!({"type":"result","usage":{"input_tokens":12000,"output_tokens":52},
        "modelUsage":{"main":{"inputTokens":70000, "contextWindow":4000}}});
    d.frame(result.clone(), &mut io); // A lone ledger row need not be the main model.
    d.frame(json!({"type":"system","subtype":"init","model":"main"}), &mut io);
    d.frame(result, &mut io);
    d.frame(json!({"type":"assistant","message":{"model":"main","usage":{"output_tokens":12}}}), &mut io);
    d.frame(json!({"type":"assistant","message":{"model":"<synthetic>","usage":{"input_tokens":0}}}), &mut io);
    d.frame(json!({"type":"assistant","message":{"model":"main","usage":{"input_tokens":0}}}), &mut io);
    d.frame(json!({"type":"system","subtype":"compact_boundary","compact_metadata":{"pre_tokens":3999}}), &mut io);
    assert_eq!(context_events(&events), [
        (None, Some(4000)), (Some(0), Some(4000)), (None, Some(4000)),
    ]);
}

#[test]
fn compaction_clears_usage_even_before_capacity_is_known() {
    let (mut d, mut io, events) = driver();
    d.frame(json!({"type":"assistant","message":{"model":"main","usage":{"input_tokens":800}}}), &mut io);
    d.frame(json!({"type":"system","subtype":"compact_boundary","compact_metadata":{"pre_tokens":800}}), &mut io);
    assert_eq!(context_events(&events), [(Some(800), None), (None, None)]);
}

#[test]
fn server_tool_loop_reports_last_model_iteration_not_message_aggregate() {
    let (mut d, mut io, events) = driver();
    d.frame(json!({"type":"stream_event","event":{"type":"message_start","message":{"model":"main"}}}), &mut io);
    d.frame(json!({"type":"stream_event","event":{"type":"message_delta","usage":{
        "input_tokens":400,"iterations":[
            {"type":"message","input_tokens":180,"model":"main"},
            {"type":"fallback_message","input_tokens":220,"cache_read_input_tokens":20,
                "cache_creation_input_tokens":0,"model":"fallback"},
            {"type":"compaction","input_tokens":45}
        ]}}}), &mut io);
    d.frame(json!({"type":"result","modelUsage":{"main":{"contextWindow":1000},
        "fallback":{"contextWindow":2000}}}), &mut io);
    assert_eq!(context_events(&events), [(Some(240), None), (Some(240), Some(2000))]);
}

#[test]
fn rate_limit_events_report_every_named_window_as_a_percentage() {
    let (mut d, mut io, rx) = driver();
    d.frame(json!({"type":"rate_limit_event","rate_limit_info":{
        "status":"allowed_warning","rateLimitType":"five_hour","utilization":0.82,"resetsAt":1_796_916_600,
        "unifiedWindows":{
            "seven_day":{"utilization":0.31,"resetsAt":1_797_296_400},
            "overage":{"utilization":0.5}
        }
    }}), &mut io);
    d.frame(json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}), &mut io);
    let limits: Vec<_> = events(&rx).into_iter().filter_map(|event| match event {
        Event::RateLimits(reading) => Some(reading), _ => None,
    }).collect();
    let at = |s| Some(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(s));
    let [reading] = limits.as_slice() else { panic!("one reading expected: {limits:?}") };
    assert_eq!(reading.windows.len(), 2);
    assert_eq!(reading.windows[0].kind, WindowKind::FiveHour);
    assert!((reading.windows[0].used - 82.).abs() < 0.01);
    assert_eq!(reading.windows[0].resets_at, at(1_796_916_600));
    assert!(matches!(&reading.windows[1], Window { kind: WindowKind::Weekly, resets_at, .. } if *resets_at == at(1_797_296_400)));
}
