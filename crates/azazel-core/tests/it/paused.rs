use std::path::Path;

use azazel_agent::TranscriptSink;
use azazel_ai::{AssistantMeta, Block, Message, StopReason, Usage, WireApi};
use azazel_core::SessionStore;

#[test]
fn a_run_that_ends_on_a_paused_reply_was_cut_short() {
    let dir = tempfile::tempdir().unwrap();
    for (stop, cut_short) in [(StopReason::Pause, true), (StopReason::Stop, false)] {
        let store = SessionStore::create(dir.path(), Path::new("/work"), None).unwrap();
        store.message(&Message::user("go"));
        store.run_started(None);
        let meta = AssistantMeta {
            provider: "mock".into(),
            model: "m".into(),
            api: WireApi::AnthropicMessages,
            usage: Usage::default(),
            stop,
            response_id: None,
            duration_ms: 0,
            sources: Vec::new(),
            phases: Vec::new(),
        };
        store.message(&Message::assistant(vec![Block::text("half")], meta));
        assert_eq!(store.interrupted_run(None).is_some(), cut_short, "{stop:?}");
    }
}
