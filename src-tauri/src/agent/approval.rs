//! Questions put to the user in Kybl before an agent deletes or replaces files: the page shows
//! them (event `agent-approval`, or `agent_pending` when it loads) and answers with
//! `agent_approval_answer`. Nobody answering in [`WAIT`] is a no; so is the agent hanging up.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::{oneshot, watch};

pub const WAIT: Duration = Duration::from_secs(300);
/// Questions waiting at once, at most: more are refused rather than piled up on screen.
const MAX_PENDING: usize = 5;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub id: String,
    /// what the agent says it is
    pub client: String,
    /// one line: "Delete 3 files from Production › photos"
    pub title: String,
    /// the paths concerned (the first ones of a long list) and other facts
    pub lines: Vec<String>,
    /// red button and wording: true for deletes, false for replacing files
    pub destructive: bool,
    /// a warning under the list ("This can't be undone.")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// milliseconds since the epoch, after which it counts as declined
    pub expires: i64,
}

/// Questions waiting, with where their answer goes.
type Waiting = HashMap<String, (Question, oneshot::Sender<bool>)>;
static PENDING: LazyLock<Mutex<Waiting>> = LazyLock::new(Default::default);

/// What to ask: see [`Question`].
#[derive(Default)]
pub struct Prompt {
    pub title: String,
    pub lines: Vec<String>,
    pub destructive: bool,
    pub warning: Option<String>,
}

pub enum Answer {
    Allowed,
    Declined,
    TimedOut,
    /// the agent hung up while waiting
    Gone,
    /// too many questions already waiting
    Busy,
}

/// Puts the question to the user (bringing the window up) and waits for the answer.
pub async fn ask(app: &AppHandle, client: &str, p: Prompt, mut closed: watch::Receiver<bool>) -> Answer {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let q = Question { id: id.clone(), client: client.to_string(), title: p.title, lines: p.lines, destructive: p.destructive, warning: p.warning, expires: super::audit::now_ms() + WAIT.as_millis() as i64 };
    let (tx, rx) = oneshot::channel();
    {
        let mut p = PENDING.lock().unwrap();
        if p.len() >= MAX_PENDING {
            return Answer::Busy;
        }
        p.insert(id.clone(), (q.clone(), tx));
    }
    // the window may be hidden in the menu bar, or not made at all (started at login): it is
    // made and brought up, and the page asks for what is pending as it loads
    #[cfg(desktop)]
    crate::app::tray::show_main(app);
    let _ = app.emit("agent-approval", &q);
    let answer = tokio::select! {
        r = rx => match r {
            Ok(true) => Answer::Allowed,
            Ok(false) => Answer::Declined,
            Err(_) => Answer::Declined,
        },
        _ = tokio::time::sleep(WAIT) => Answer::TimedOut,
        // set, or its sender dropped: the connection is over
        _ = async {
            loop {
                if *closed.borrow_and_update() || closed.changed().await.is_err() {
                    return;
                }
            }
        } => Answer::Gone,
    };
    if PENDING.lock().unwrap().remove(&id).is_some() {
        // still on screen: taken down
        let _ = app.emit("agent-approval-closed", &id);
    }
    answer
}

pub fn pending() -> Vec<Question> {
    let mut v: Vec<Question> = PENDING.lock().unwrap().values().map(|(q, _)| q.clone()).collect();
    v.sort_by_key(|q| q.expires);
    v
}

/// The user's answer. Answering one that is gone (timed out, the agent hung up) does nothing.
pub fn answer(id: &str, allow: bool) -> bool {
    match PENDING.lock().unwrap().remove(id) {
        Some((_, tx)) => tx.send(allow).is_ok(),
        None => false,
    }
}
