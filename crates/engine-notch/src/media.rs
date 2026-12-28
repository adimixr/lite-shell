//! Follows the system's media sessions (GSMTC).
//!
//! All calls happen on one worker thread, so a player that responds slowly
//! cannot freeze the notch. The thread sleeps until something changes.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{Result, RuntimeType};

use crate::content::{Content, Controls, TICKS_PER_SECOND, Timeline};
use crate::{Action, artwork};

/// Windows file time (1601) to Unix time (1970), in 100 ns units.
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

enum Message {
    /// A session appeared, disappeared or became the current one.
    Sessions,
    /// Title, artist or album art.
    Properties,
    /// Playing or paused, available buttons, position.
    Playback,
    Act(Action),
    Stop,
}

pub struct Media {
    messages: Sender<Message>,
}

impl Media {
    /// `changed` is called on the worker thread whenever there is news. `None`
    /// means that no app offers media.
    pub fn start(changed: impl Fn(Option<Content>) + Send + 'static) -> Self {
        let (messages, receiver) = channel();
        let events = messages.clone();
        let _ = std::thread::Builder::new().name("notch-media".into()).spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED);
            if Worker::new(events, Box::new(changed)).and_then(|w| w.run(receiver)).is_err() {
                // No media support on this system: the notch stays hidden.
            }
            if com.is_ok() {
                CoUninitialize();
            }
        });
        Self { messages }
    }

    /// Asks the shown player to do something. Never blocks.
    pub fn send(&self, action: Action) {
        let _ = self.messages.send(Message::Act(action));
    }
}

impl Drop for Media {
    /// Does not wait: the thread may be stuck in a player that has hung.
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Stop);
    }
}

struct Worker {
    manager: Manager,
    manager_tokens: [i64; 2],
    events: Sender<Message>,
    changed: Box<dyn Fn(Option<Content>)>,
    sessions: Vec<Subscribed>,
    shown: Option<Session>,
    content: Option<Content>,
    /// When and where the user last asked to jump to in this track.
    seek: Option<(Instant, i64)>,
}

impl Worker {
    fn new(events: Sender<Message>, changed: Box<dyn Fn(Option<Content>)>) -> Result<Self> {
        let manager = Manager::RequestAsync()?.join()?;
        let manager_tokens = [
            manager.SessionsChanged(&notify(&events, || Message::Sessions))?,
            manager.CurrentSessionChanged(&notify(&events, || Message::Sessions))?,
        ];
        let _ = events.send(Message::Sessions);
        Ok(Self {
            manager,
            manager_tokens,
            events,
            changed,
            sessions: Vec::new(),
            shown: None,
            content: None,
            seek: None,
        })
    }

    fn run(mut self, messages: Receiver<Message>) -> Result<()> {
        while let Ok(first) = messages.recv() {
            let (mut sessions, mut properties) = (false, false);
            // Players send bursts of events; handle each burst once.
            for message in std::iter::once(first).chain(messages.try_iter()) {
                match message {
                    Message::Sessions => sessions = true,
                    Message::Properties => properties = true,
                    Message::Playback => {}
                    Message::Act(action) => self.act(action),
                    Message::Stop => return Ok(()),
                }
            }
            if sessions {
                self.subscribe();
            }
            self.update(sessions || properties);
        }
        Ok(())
    }

    /// Listens to every session, so that one starting to play is noticed.
    fn subscribe(&mut self) {
        let Ok(sessions) = self.manager.GetSessions() else { return };
        self.sessions = sessions
            .into_iter()
            .filter_map(|session| Subscribed::new(session, &self.events).ok())
            .collect();
    }

    /// The current session if it is playing, else any that is, else the
    /// current one.
    fn pick(&self) -> Option<Session> {
        let current = self.manager.GetCurrentSession().ok();
        let playing = |s: &Session| {
            s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()) == Ok(Status::Playing)
        };
        if current.as_ref().is_some_and(playing) {
            return current;
        }
        self.sessions.iter().map(|s| &s.session).find(|s| playing(s)).cloned().or(current)
    }

    fn update(&mut self, mut reload: bool) {
        let session = self.pick();
        reload |= session != self.shown;
        let track = self.content.as_ref().map(|c| (c.title.clone(), c.artist.clone()));
        let previous = if session == self.shown { self.content.take() } else { None };
        self.shown = session;
        let mut next = self.shown.as_ref().and_then(|s| read(s, previous, reload).ok().flatten());
        if next.as_ref().map(|c| (c.title.clone(), c.artist.clone())) != track {
            self.seek = None;
        }
        if let Some(content) = &mut next {
            content.timeline = content.timeline.map(|t| t.after_seek(self.seek));
        }
        self.content = next.clone();
        (self.changed)(next);
    }

    fn act(&mut self, action: Action) {
        let Some(session) = &self.shown else { return };
        let started = match action {
            Action::Previous => session.TrySkipPreviousAsync(),
            Action::PlayPause => session.TryTogglePlayPauseAsync(),
            Action::Next => session.TrySkipNextAsync(),
            Action::Seek(fraction) => {
                let Some(timeline) = self.content.as_ref().and_then(|c| c.timeline) else {
                    return;
                };
                let position = (timeline.length as f64 * fraction.clamp(0.0, 1.0) as f64) as i64;
                self.seek = Some((Instant::now(), position));
                // Ours counts from zero, but the player may start elsewhere.
                let start = session.GetTimelineProperties().and_then(|t| t.StartTime());
                session.TryChangePlaybackPositionAsync(position + start.map_or(0, |s| s.duration))
            }
        };
        // The player confirms by raising an event, so there is nothing to wait
        // for. If it refuses, the notch simply does not change.
        drop(started);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let [sessions, current] = self.manager_tokens;
        let _ = self.manager.RemoveSessionsChanged(sessions);
        let _ = self.manager.RemoveCurrentSessionChanged(current);
    }
}

/// An event handler that only wakes the worker.
fn notify<S: RuntimeType + 'static, A: RuntimeType + 'static>(
    events: &Sender<Message>,
    message: fn() -> Message,
) -> TypedEventHandler<S, A> {
    let events = events.clone();
    TypedEventHandler::new(move |_, _| {
        let _ = events.send(message());
        Ok(())
    })
}

struct Subscribed {
    session: Session,
    tokens: [i64; 3],
}

impl Subscribed {
    fn new(session: Session, events: &Sender<Message>) -> Result<Self> {
        let tokens = [
            session.MediaPropertiesChanged(&notify(events, || Message::Properties))?,
            session.PlaybackInfoChanged(&notify(events, || Message::Playback))?,
            session.TimelinePropertiesChanged(&notify(events, || Message::Playback))?,
        ];
        Ok(Self { session, tokens })
    }
}

impl Drop for Subscribed {
    fn drop(&mut self) {
        let [properties, playback, timeline] = self.tokens;
        let _ = self.session.RemoveMediaPropertiesChanged(properties);
        let _ = self.session.RemovePlaybackInfoChanged(playback);
        let _ = self.session.RemoveTimelinePropertiesChanged(timeline);
    }
}

/// `previous` is what was last read from the same session.
fn read(session: &Session, previous: Option<Content>, reload: bool) -> Result<Option<Content>> {
    let info = session.GetPlaybackInfo()?;
    let status = info.PlaybackStatus()?;
    if matches!(status, Status::Closed | Status::Stopped) {
        return Ok(None);
    }
    let mut content = match previous {
        Some(previous) if !reload => previous,
        previous => {
            let properties = session.TryGetMediaPropertiesAsync()?.join()?;
            let title = properties.Title()?.to_string_lossy();
            if title.is_empty() {
                // Many players send a blank title between two tracks.
                let Some(previous) = previous else { return Ok(None) };
                previous
            } else {
                Content {
                    title,
                    artist: properties.Artist()?.to_string_lossy(),
                    artwork: properties.Thumbnail().and_then(|t| artwork::load(&t)).ok(),
                    ..Default::default()
                }
            }
        }
    };
    let available = info.Controls()?;
    let on = |value: Result<bool>| value.unwrap_or(false);
    content.playing = status == Status::Playing;
    content.timeline = timeline(session, info.PlaybackRate().and_then(|r| r.Value()).ok());
    content.controls = Controls {
        previous: on(available.IsPreviousEnabled()),
        play_pause: on(available.IsPlayPauseToggleEnabled())
            || on(available.IsPlayEnabled())
            || on(available.IsPauseEnabled()),
        next: on(available.IsNextEnabled()),
        seek: on(available.IsPlaybackPositionEnabled()) && content.timeline.is_some(),
    };
    Ok(Some(content))
}

fn timeline(session: &Session, rate: Option<f64>) -> Option<Timeline> {
    let t = session.GetTimelineProperties().ok()?;
    let start = t.StartTime().ok()?.duration;
    let length = t.EndTime().ok()?.duration - start;
    if length < TICKS_PER_SECOND {
        return None; // live streams, or players that do not report a length
    }
    let updated = t.LastUpdatedTime().ok()?.universal_time;
    Some(Timeline {
        position: t.Position().ok()?.duration - start,
        measured: Instant::now().checked_sub(age(updated)).unwrap_or_else(Instant::now),
        length,
        rate: rate.filter(|r| *r > 0.0).unwrap_or(1.0),
    })
}

/// Time since a report. Some players leave the date empty or set it wrong.
fn age(updated: i64) -> Duration {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let now = (now.as_nanos() / 100) as i64 + UNIX_EPOCH_TICKS;
    let ticks = now.saturating_sub(updated);
    if (0..24 * 3600 * TICKS_PER_SECOND).contains(&ticks) {
        Duration::from_nanos(ticks as u64 * 100)
    } else {
        Duration::ZERO
    }
}
