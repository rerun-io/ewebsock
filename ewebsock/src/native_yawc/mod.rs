//! Native client with permessage-deflate support.

mod handshake;
mod socket;

use std::future::pending;
#[cfg(not(feature = "tokio"))]
use std::{
    sync::mpsc::{Receiver, TryRecvError},
    task::Poll,
};

use tokio::sync::mpsc;

use crate::{EventHandler, Options, Result, WsEvent, WsMessage};
use socket::run;

/// Sends messages to the server. Dropping the sender closes the connection.
pub struct WsSender {
    tx: Option<mpsc::Sender<Command>>,
    dropped: usize,
}

const QUEUE_CAPACITY: usize = 1000;

enum Command {
    Send(WsMessage),
    Forget,
}

impl WsSender {
    /// Queue a message after [`WsEvent::Opened`]. If 1000 messages are waiting,
    /// drop the new message and log the cumulative count.
    pub fn send(&mut self, msg: WsMessage) {
        if let Some(tx) = &self.tx {
            // The sole sender reserves the last slot for Forget.
            if tx.capacity() > 1 {
                let _result = tx.try_send(Command::Send(msg));
            } else {
                self.dropped = self.dropped.saturating_add(1);
                log::warn!("WebSocket send queue full, dropped={}", self.dropped);
            }
        }
    }

    /// Close the connection after queued messages have been sent.
    pub fn close(&mut self) {
        self.tx = None;
    }

    /// Keep receiving messages after dropping the sender.
    pub fn forget(self) {
        if let Some(tx) = self.tx {
            let _result = tx.try_send(Command::Forget);
        }
    }
}

pub(crate) fn ws_connect_impl(
    url: String,
    options: Options,
    on_event: EventHandler,
) -> Result<WsSender> {
    let (tx, rx) = mpsc::channel(QUEUE_CAPACITY + 1);
    spawn(url, options, on_event, Some(rx))?;
    Ok(WsSender {
        tx: Some(tx),
        dropped: 0,
    })
}

pub(crate) fn ws_receive_impl(url: String, options: Options, on_event: EventHandler) -> Result<()> {
    spawn(url, options, on_event, None)
}

fn spawn(
    url: String,
    options: Options,
    mut on_event: EventHandler,
    rx: Option<mpsc::Receiver<Command>>,
) -> Result<()> {
    let task = async move {
        let outgoing = async_stream::stream! {
            if let Some(mut queue) = rx {
                while let Some(command) = queue.recv().await {
                    match command {
                        Command::Send(message) => yield message,
                        Command::Forget => pending::<()>().await,
                    }
                }
            } else {
                pending::<()>().await;
            }
        };
        if let Err(error) = run(&url, options, &mut on_event, outgoing).await {
            let _control = on_event(WsEvent::Error(error));
        }
    };
    #[cfg(feature = "tokio")]
    tokio::runtime::Handle::try_current()
        .map_err(|err| err.to_string())?
        .spawn(task);
    #[cfg(not(feature = "tokio"))]
    {
        let runtime = runtime()?;
        std::thread::Builder::new()
            .name("ewebsock".to_owned())
            .spawn(move || runtime.block_on(task))
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[cfg(not(feature = "tokio"))]
fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())
}

/// Receive messages on the calling thread.
///
/// # Errors
/// Returns connection and read errors directly.
#[cfg(not(feature = "tokio"))]
pub fn ws_receiver_blocking(url: &str, options: Options, on_event: &EventHandler) -> Result<()> {
    runtime()?.block_on(run(url, options, on_event, futures_util::stream::pending()))
}

/// Send and receive messages on the calling thread.
///
/// # Errors
/// Returns connection, read and write errors directly.
#[cfg(not(feature = "tokio"))]
pub fn ws_connect_blocking(
    url: &str,
    options: Options,
    on_event: &EventHandler,
    rx: &Receiver<WsMessage>,
) -> Result<()> {
    runtime()?.block_on(async {
        // A std receiver cannot wake the runtime. Check it on each socket
        // wakeup and, when configured, at the same interval as blocking reads.
        let mut ticks = options
            .read_timeout
            .filter(|wait| !wait.is_zero())
            .map(|wait| {
                let mut timer = tokio::time::interval(wait);
                timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                timer
            });
        let outgoing = futures_util::stream::poll_fn(|cx| {
            if ticks
                .as_mut()
                .is_some_and(|timer| timer.poll_tick(cx).is_ready())
            {
                cx.waker().wake_by_ref();
            }
            match rx.try_recv() {
                Ok(message) => Poll::Ready(Some(message)),
                Err(TryRecvError::Disconnected) => Poll::Ready(None),
                Err(TryRecvError::Empty) => Poll::Pending,
            }
        });
        run(url, options, on_event, outgoing).await
    })
}
