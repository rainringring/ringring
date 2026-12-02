use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    extract::State,
    response::{
        IntoResponse, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{StreamExt, stream};
use tokio::{
    sync::broadcast,
    time::{Instant, timeout_at},
};

use crate::{AppState, auth::Session};

#[derive(Clone)]
pub(crate) enum Change {
    Message(Audience),
    Recall(Audience),
    GroupUpdated { id: u64, members: Arc<[u64]> },
    Read(u64),
    SessionEnded([u8; 32]),
}

#[derive(Clone)]
pub(crate) enum Audience {
    Room,
    Direct { sender: u64, recipient: u64 },
    Group { id: u64, members: Arc<[u64]> },
}

impl Audience {
    fn thread_for(self, user: u64) -> Option<String> {
        match self {
            Self::Room => Some("room/0".into()),
            Self::Direct { sender, recipient } if user == sender => {
                Some(format!("direct/{recipient}"))
            }
            Self::Direct { sender, recipient } if user == recipient => {
                Some(format!("direct/{sender}"))
            }
            Self::Group { id, members } if members.contains(&user) => Some(format!("group/{id}")),
            _ => None,
        }
    }
}

pub(crate) async fn events(State(state): State<AppState>, session: Session) -> impl IntoResponse {
    let receiver = state.chat_events.subscribe();
    let remaining = Duration::try_from(session.expires_at - time::OffsetDateTime::now_utc())
        .unwrap_or_default();
    let deadline = Instant::now() + remaining.min(Duration::from_secs(60));
    let user = session.user_id;
    let token = session.token_hash;
    let updates = stream::unfold(receiver, move |mut receiver| async move {
        loop {
            if Instant::now() >= deadline {
                return None;
            }
            let event = match timeout_at(deadline, receiver.recv()).await {
                Ok(Ok(Change::SessionEnded(ended))) if ended == token => return None,
                Ok(Ok(Change::Read(reader))) if reader == user => {
                    Event::default().event("overview").data("all")
                }
                Ok(Ok(Change::GroupUpdated { id, members })) if members.contains(&user) => {
                    Event::default().event("group").data(format!("group/{id}"))
                }
                Ok(Ok(Change::Message(audience))) => match audience.thread_for(user) {
                    Some(thread) => Event::default().event("change").data(thread),
                    None => continue,
                },
                Ok(Ok(Change::Recall(audience))) => match audience.thread_for(user) {
                    Some(thread) => Event::default().event("recall").data(thread),
                    None => continue,
                },
                Ok(Ok(_)) => continue,
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    Event::default().event("resync").data("all")
                }
                _ => return None,
            };
            return Some((Ok::<_, Infallible>(event), receiver));
        }
    });
    let ready = stream::once(async { Ok(Event::default().event("ready").data("all")) });
    Sse::new(ready.chain(updates)).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
