//! Newline-delimited JSON-RPC bridge over stdin/stdout for native GUI frontends
//! (such as the macOS app). Keeps all Pathfinder invariants (A2, A4–A7) in the
//! Rust core while streaming live deltas, thoughts, and tool calls.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde::Deserialize;
use serde_json::json;

use crate::engine::{StreamEvent, StreamSink};
use crate::runtime::{Runtime, TurnInput};
use crate::store::Store;
use crate::stream::ToolKind;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    NewSession {
        id: String,
        cwd: String,
    },
    DeleteSession {
        id: String,
        session_id: String,
    },
    RenameSession {
        id: String,
        session_id: String,
        title: String,
    },
    Turn {
        id: String,
        session_id: String,
        text: String,
        #[serde(default)]
        files: Vec<String>,
    },
    Ping {
        id: String,
    },
}

fn emit(out: &Arc<Mutex<io::Stdout>>, value: serde_json::Value) {
    if let Ok(mut guard) = out.lock() {
        let _ = serde_json::to_writer(&mut *guard, &value);
        let _ = guard.write_all(b"\n");
        let _ = guard.flush();
    }
}

fn tool_kind_str(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Fetch => "fetch",
        ToolKind::Other => "other",
    }
}

pub async fn run(runtime: Arc<Runtime>, store: Arc<Store>) -> Result<()> {
    let stdout = Arc::new(Mutex::new(io::stdout()));
    emit(
        &stdout,
        json!({
            "event": "ready",
            "version": env!("CARGO_PKG_VERSION"),
        }),
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if !l.trim().is_empty() && tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    while let Some(line) = rx.recv().await {
        let req: Request = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                emit(
                    &stdout,
                    json!({ "event": "error", "error": format!("bad request: {e}") }),
                );
                continue;
            }
        };

        match req {
            Request::Ping { id } => {
                emit(&stdout, json!({ "id": id, "ok": true }));
            }
            Request::NewSession { id, cwd } => {
                let session_id = uuid::Uuid::new_v4().to_string();
                let path = PathBuf::from(&cwd);
                match runtime.create_session(session_id, path) {
                    Ok(session) => {
                        emit(
                            &stdout,
                            json!({
                                "id": id,
                                "ok": true,
                                "session_id": session.id,
                                "cwd": session.cwd.display().to_string(),
                            }),
                        );
                    }
                    Err(e) => {
                        emit(
                            &stdout,
                            json!({ "id": id, "ok": false, "error": format!("{e:#}") }),
                        );
                    }
                }
            }
            Request::DeleteSession { id, session_id } => match store.delete_session(&session_id) {
                Ok(()) => emit(&stdout, json!({ "id": id, "ok": true })),
                Err(e) => emit(
                    &stdout,
                    json!({ "id": id, "ok": false, "error": format!("{e:#}") }),
                ),
            },
            Request::RenameSession {
                id,
                session_id,
                title,
            } => match store.rename_session(&session_id, &title) {
                Ok(_) => emit(&stdout, json!({ "id": id, "ok": true })),
                Err(e) => emit(
                    &stdout,
                    json!({ "id": id, "ok": false, "error": format!("{e:#}") }),
                ),
            },
            Request::Turn {
                id,
                session_id,
                text,
                files,
            } => {
                let out_stream = stdout.clone();
                let req_id = id.clone();
                let sink: StreamSink = Arc::new(move |ev: StreamEvent| match ev {
                    StreamEvent::TextDelta(t) => {
                        emit(
                            &out_stream,
                            json!({ "event": "delta", "id": req_id, "text": t }),
                        );
                    }
                    StreamEvent::Thought(t) => {
                        emit(
                            &out_stream,
                            json!({ "event": "thought", "id": req_id, "text": t }),
                        );
                    }
                    StreamEvent::ToolStart(t) => {
                        emit(
                            &out_stream,
                            json!({
                                "event": "tool_start",
                                "id": req_id,
                                "tool_id": t.id,
                                "title": t.title,
                                "kind": tool_kind_str(t.kind),
                            }),
                        );
                    }
                    StreamEvent::ToolUpdate {
                        id: tool_id,
                        content,
                    } => {
                        emit(
                            &out_stream,
                            json!({
                                "event": "tool_update",
                                "id": req_id,
                                "tool_id": tool_id,
                                "summary": content.summary(),
                            }),
                        );
                    }
                    StreamEvent::ToolEnd { id: tool_id, ok } => {
                        emit(
                            &out_stream,
                            json!({
                                "event": "tool_end",
                                "id": req_id,
                                "tool_id": tool_id,
                                "ok": ok,
                            }),
                        );
                    }
                });

                let input = TurnInput {
                    text,
                    files: files.into_iter().map(PathBuf::from).collect(),
                };
                match runtime.handle_turn(&session_id, input, sink).await {
                    Ok(output) => {
                        emit(
                            &stdout,
                            json!({
                                "id": id,
                                "ok": true,
                                "session_id": session_id,
                                "reply": output.reply,
                            }),
                        );
                    }
                    Err(e) => {
                        emit(
                            &stdout,
                            json!({
                                "id": id,
                                "ok": false,
                                "session_id": session_id,
                                "error": format!("{e:#}"),
                            }),
                        );
                    }
                }
            }
        }
    }

    Ok(())
}
