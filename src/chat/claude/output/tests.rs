use async_channel::Receiver;
use serde_json::{Value, json};

use super::{Event, Kind, Output, Wire};

struct Session {
    output: Output,
    io: Wire,
    events: Receiver<Event>,
}

impl Session {
    fn new() -> Self {
        let (io, events) = Wire::test();
        Self { output: Output::default(), io, events }
    }

    fn stream(&mut self, event: Value) {
        self.output.message(json!({"type":"stream_event", "event":event}), &mut self.io);
    }

    fn start(&mut self, block: Value) {
        self.stream(json!({"type":"message_start","message":{"id":"m"}}));
        self.stream(json!({"type":"content_block_start","index":0,"content_block":block}));
    }

    fn input(&mut self, fragment: &str) {
        self.stream(json!({"type":"content_block_delta","index":0,
            "delta":{"type":"input_json_delta","partial_json":fragment}}));
    }

    fn stop(&mut self) {
        self.stream(json!({"type":"content_block_stop","index":0}));
    }

    fn snapshot(&mut self, block: Value) {
        self.output.message(json!({"type":"assistant","message":{"id":"m","content":[block]}}), &mut self.io);
    }

    fn code(&self, path: Option<&str>, expected: &str, append: bool, done: bool) {
        let Event::Code { key, path: actual, text, append: a, done: d } = self.events.try_recv().unwrap() else {
            panic!("expected only a code update for this tool");
        };
        assert_eq!(key, "claude:code:tool1");
        assert_eq!((actual.as_deref(), text.as_str(), a, d), (path, expected, append, done));
    }
}

fn tool(name: &str, input: Value) -> Value {
    json!({"type":"tool_use","name":name,"id":"tool1","input":input})
}

#[test]
fn write_delivers_decoded_source_before_the_string_or_object_is_complete() {
    let mut s = Session::new();
    s.start(tool("Write", json!({})));
    s.code(None, "", false, false);
    s.input(r#"{"unknown":[{"content":"ignore } quotes: \""}],"file_path":"C:\\src\\a.rs","\u0063ontent":"  α"#);
    s.code(Some(r"C:\src\a.rs"), "+  α", true, false);
    // Every character boundary is a possible transport split, including inside
    // an escaped quote, a CRLF, a BMP escape and both halves of a surrogate pair.
    let mut tail = String::new();
    for c in r#"\r\n\t\"\\\/\u00e9\ud83d\ude80\n\n "}"#.chars() {
        s.input(c.encode_utf8(&mut [0; 4]));
        while let Ok(event) = s.events.try_recv() {
            let Event::Code { text, append: true, done: false, path: None, .. } = event else {
                panic!("source fragments must append, never replace or expose raw tool JSON");
            };
            tail.push_str(&text);
        }
    }
    assert_eq!(tail, "\r\n+\t\"\\/é🚀\n+\n+ ");
    s.stop();
    s.code(None, "", true, true);
    s.snapshot(tool("Write", json!({"file_path":"final.rs","content":"final\n"})));
    s.code(Some("final.rs"), "+final\n", false, true);
    assert!(s.events.is_empty());
}

#[test]
fn edit_streams_removals_and_additions_and_accepts_a_late_path() {
    let mut s = Session::new();
    s.start(tool("Edit", json!({})));
    s.code(None, "", false, false);
    s.input(r#"{"old_string":"old\n last"#);
    s.code(None, "-old\n- last", true, false);
    s.input(r#"","replace_all":true,"new_string":""#);
    s.input(r#"\n "#);
    s.code(None, "\n+\n+ ", true, false);
    s.input(r#"inserted\r\n","file_path":"x.rs"}"#);
    s.code(Some("x.rs"), "inserted\r\n", true, false);
    s.stop();
    s.code(None, "", true, true);
    assert!(s.events.is_empty());
}

#[test]
fn snapshot_only_edit_reconstructs_a_complete_diff_and_noncode_tools_stay_opaque() {
    let mut s = Session::new();
    s.snapshot(tool("Edit", json!({"new_string":"\tnew\n","file_path":"a b","old_string":"old\r\n\r\n"})));
    s.code(Some("a b"), "-old\r\n-\r\n+\tnew\n", false, true);
    s.start(tool("Bash", json!({})));
    s.input(r#"{"command":"echo"#);
    assert!(matches!(s.events.try_recv(), Ok(Event::Text { kind: Kind::Tool, append: false, .. })));
    assert!(matches!(s.events.try_recv(), Ok(Event::Text { kind: Kind::Tool, append: true, text, .. }) if text == r#"{"command":"echo"#));
    s.stop();
    assert!(s.events.is_empty());
}

#[test]
fn thinking_stop_and_later_authoritative_snapshot_are_not_new_thinking_deltas() {
    let mut s = Session::new();
    s.start(json!({"type":"thinking","thinking":""}));
    s.stream(json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"consider"}}));
    s.stop();
    s.snapshot(json!({"type":"thinking","thinking":"considered"}));
    for (append, expected) in [(true, "consider"), (false, "considered")] {
        assert!(matches!(s.events.try_recv(), Ok(Event::Text { kind: Kind::Thought, key, text, append: a })
            if key == "claude:block:m:0" && text == expected && a == append));
        assert!(matches!(s.events.try_recv(), Ok(Event::EndThought(key)) if key == "claude:block:m:0"));
    }
    assert!(s.events.is_empty());
}
