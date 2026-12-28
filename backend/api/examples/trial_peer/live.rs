//! Directed trials only. The two builds each supply their own sound worker.
#[path = "../../../node/tests/support/voice_recorder.rs"]
mod voice_recorder;
#[allow(dead_code)]
#[path = "../../../node/tests/support/voice_worker.rs"]
mod voice_worker;

use super::{Result, err, local_only};
use lalia_api::api::voice::*;
use lalia_api::api::{FeatureDto, session_node, wait};
use lalia_node::sync::Node;
use lalia_node::sync::folders::ListState;
use lalia_node::voice::{
    App, Command, Mic, Person, Pictures, Place, Sign, Sound, Stream, Tile, View,
};
use lalia_proto::ids::DeviceId;
use lalia_screen::{Drawn, Shown};
use lalia_voice::wire::Route;
use std::sync::Arc;
use tokio::sync::Notify;
use voice_recorder::Recorder;
use voice_worker::{Act, Worker};

pub(super) struct Call {
    join: u64,
    press: u64,
    place: Place,
    other: DeviceId,
    worker: Worker,
    recorder: Option<Recorder>,
    watched: Option<Stream>,
    heard: usize,
}

async fn until(node: &Node, test: impl Fn(&View) -> bool) -> Result<Arc<View>> {
    let mut views = node.voice().view();
    let view = views.wait_for(|v| test(v)).await.map_err(err)?;
    Ok(Arc::clone(&view))
}

impl Call {
    fn person<'a>(&self, view: &'a View) -> Option<&'a Person> {
        let mine = view.mine.as_ref()?;
        let [person] = view.places.get(&self.place)?.as_slice() else {
            return None;
        };
        (mine.number == self.join && mine.place == self.place && person.device == self.other)
            .then_some(person)
    }

    async fn gate(&mut self, open: bool) -> Result<()> {
        let heard = self
            .worker
            .heard
            .wait_for(|h| h.ended || h.mic.is_some() == open);
        if heard.await.map_err(err)?.ended {
            return Err("sound worker ended".into());
        }
        Ok(())
    }

    async fn speak(&mut self, id: u64, node: &Node, n: u32) -> Result<()> {
        if self.worker.heard.borrow().mic.is_none() {
            self.press += 1;
        }
        do_talk(id, self.join, 1, 1, self.press, 0)?;
        self.gate(true).await?;
        let packet = Act::Speak(n, n.to_be_bytes().repeat(10), node.voice().micros());
        self.worker.act(packet).await;
        until(node, |v| {
            v.mine.as_ref().is_some_and(|m| matches!(m.mic, Mic::On(_)))
        })
        .await?;
        Ok(())
    }

    async fn hear(&mut self, n: u32) -> Result<()> {
        let next = self.heard;
        let got = self
            .worker
            .heard
            .wait_for(|h| h.ended || h.played.len() > next);
        let got = got.await.map_err(err)?;
        let Some((from, _, _, number, bytes)) = got.played.get(next) else {
            return Err("worker ended before the packet".into());
        };
        if from != self.other.as_bytes() || *number != n || *bytes != n.to_be_bytes().repeat(10) {
            return Err(format!(
                "expected packet {n} from the other device, got {:?}",
                got.played
            ));
        }
        self.heard += 1;
        Ok(())
    }

    async fn sound(&mut self, node: &Node, word: Option<u32>) -> Result<String> {
        if self.recorder.is_some() == word.is_some() {
            return Err("expected a change between sound and no sound".into());
        }
        let app = word.map(|_| App {
            name: "Game".into(),
            program: "trial-game".into(),
        });
        let before = node.voice().view().borrow().notice;
        node.voice().send(Command::ShareSound(app.clone(), None));
        let view = until(node, |v| {
            v.notice != before
                || v.mine
                    .as_ref()
                    .and_then(|m| m.share.as_ref())
                    .is_some_and(|s| {
                        s.viewers == [self.other]
                            && s.sound.as_ref().map(|s| &s.app) == app.as_ref()
                    })
        })
        .await?;
        if view.notice != before {
            return Err(format!("could not change shared sound: {:?}", view.notice));
        }
        let Some(word) = word else {
            // Keep sending until the node itself ends the recording.
            let recorder = self.recorder.take().unwrap();
            let mut ended = recorder.ended.subscribe();
            ended.wait_for(|&over| over).await.map_err(err)?;
            return Ok("null".into());
        };
        let share = view.mine.as_ref().unwrap().share.as_ref().unwrap();
        let number = share.sound.as_ref().unwrap().number;
        let line = node.voice().take_recording(number).ok_or("no recording")?;
        // A fresh recorder starts its packet sequence at zero.
        let recorder = Recorder::start(number, line);
        recorder.word.send(Some(word)).map_err(err)?;
        let answer = recorder.number.to_string();
        self.recorder = Some(recorder);
        Ok(answer)
    }

    async fn hear_sound(&mut self, node: &Node, word: Option<u32>) -> Result<String> {
        let stream = self.watched.ok_or("not watching")?;
        until(node, |v| {
            self.person(v)
                .and_then(|p| p.shared.as_ref())
                .is_some_and(|s| {
                    s.stream == stream.1
                        && matches!(s.tile, Tile::Watching(_))
                        && s.sound == word.map(|_| 100)
                })
        })
        .await?;
        // The last word survives a flush. Check the binding even when sound is off.
        let app = word.map(|_| (*self.other.as_bytes(), 100));
        let heard = self
            .worker
            .heard
            .wait_for(|h| h.ended || (h.app == app && (word.is_none() || h.word == word)));
        let heard = heard.await.map_err(err)?;
        if heard.ended {
            return Err(format!("worker ended waiting for app sound {word:?}"));
        }
        match (word, heard.app_stream) {
            (Some(_), Some(stream)) => Ok(stream.to_string()),
            (None, None) => Ok("null".into()),
            _ => Err("wrong playback stream".into()),
        }
    }

    async fn watch(&mut self, node: &Node) -> Result<()> {
        let offered = until(node, |v| self.person(v).is_some_and(|p| p.shared.is_some())).await?;
        let share = self.person(&offered).unwrap().shared.as_ref().unwrap();
        if (share.width, share.height) != (640, 360) {
            return Err(format!("unexpected offer: {share:?}"));
        }
        let stream = (self.other, share.stream);
        node.voice().send(Command::Watch(stream));
        until(node, |v| {
            self.person(v)
                .and_then(|p| p.shared.as_ref())
                .is_some_and(|s| {
                    s.stream == stream.1 && s.tile == Tile::Watching(Pictures::Playing)
                })
        })
        .await?;
        let feed = node.voice().pictures(stream).ok_or("no picture feed")?;
        let new = Arc::new(Notify::new());
        let wake = new.clone();
        feed.listen(Some(Box::new(move || wake.notify_one())));
        let mut first = None;
        loop {
            if let Some(frame) = feed.take()
                && let Some(n) = number(&frame)
                && *first.get_or_insert(n) != n
            {
                break;
            }
            new.notified().await;
        }
        feed.listen(None);
        self.watched = Some(stream);
        Ok(())
    }
}

// As in screen/tests/nodes.rs: locate the moving box, then compare all the pixels.
fn number(frame: &Shown) -> Option<u32> {
    let drawn = Drawn {
        width: 640,
        height: 360,
        per_second: 30,
    };
    if (frame.width, frame.height, frame.rgba.len()) != (640, 360, 640 * 360 * 4) {
        return None;
    }
    let row = &frame.rgba[135 * 640 * 4..][..640 * 4];
    let left = row.as_chunks::<4>().0.iter().position(|p| p[0] > 195)?;
    let n = u32::try_from(left + 2).ok()? / 4;
    let painted = drawn.paint(n);
    let diff = frame
        .rgba
        .iter()
        .zip(painted)
        .map(|(a, b)| u64::from(a.abs_diff(b)));
    (diff.sum::<u64>() < 6 * 640 * 360 * 4).then_some(n)
}

// The app supplies no arguments to its adjacent helper. Refuse an installed
// capture binary even if the trial was invoked by hand.
fn drawn_only() -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Err("the drawn launcher trial runs on Linux only".into());
    }
    let path = std::env::current_exe()
        .map_err(err)?
        .with_file_name("lalia-share");
    let script = std::fs::read_to_string(path).map_err(err)?;
    if script != "#!/bin/sh\nexec \"$0-drawn\" --drawn\n" {
        return Err("expected the drawn-only lalia-share launcher".into());
    }
    Ok(())
}

async fn large_list(node: &Node, share: &str) -> Result<()> {
    let mut changed = node.watch_files();
    loop {
        for ((chat, item), known, _) in node.known_shares().unwrap_or_default() {
            if hex::encode([chat.as_bytes(), &item[..]].concat()) != share {
                continue;
            }
            if known.list == ListState::Unreadable {
                return Err("unreadable folder list".into());
            }
            if known.list == ListState::Here && known.told.len() == 10_001 {
                for (i, entry) in known.told.iter().enumerate() {
                    if entry.newer
                        || entry.file.path != format!("{i:05}.txt")
                        || entry.file.size != 5
                    {
                        return Err(format!("entry {i}: {entry:?}"));
                    }
                }
                return Ok(());
            }
        }
        changed.changed().await.map_err(err)?;
    }
}

pub(super) fn run(id: u64, call: &mut Option<Call>, args: &[&str]) -> Result<String> {
    if !local_only() {
        return Err("directed trials need local peers".into());
    }
    let node = session_node(id)?;
    wait(command(id, &node, call, args))
}

async fn command(id: u64, node: &Node, call: &mut Option<Call>, args: &[&str]) -> Result<String> {
    if let ["large-list", share] = args {
        large_list(node, share).await?;
        return Ok("10001".into());
    }
    if let ["join", chat, device, item] = args {
        if call.is_some() {
            return Err("already joined".into());
        }
        let mut bytes = [0; 32];
        hex::decode_to_slice(device, &mut bytes).map_err(err)?;
        let other = DeviceId::from_bytes(bytes);
        do_choose_way(id, VoiceWayDto::Hold)?;
        if item.is_empty() {
            do_join_voice(id, (*chat).into())?;
        } else {
            let film = FilmIdDto {
                feature: FeatureDto::Chat,
                item: (*item).into(),
                part: 0,
            };
            do_join_film(id, (*chat).into(), film)?;
        }
        let view = until(node, |v| v.mine.is_some()).await?;
        let mine = view.mine.as_ref().unwrap();
        let place = mine.place;
        let matches = match place.film {
            None => item.is_empty(),
            Some(f) => {
                f.part == 0
                    && f.file.is_none()
                    && hex::encode(lalia_node::chat_item_key(f.message)) == *item
            }
        };
        if !matches || hex::encode(place.audience.as_bytes()) != *chat {
            return Err(format!("joined the wrong room: {place:?}"));
        }
        let join = mine.number;
        let lines = node.voice().take_lines(join).ok_or("missing sound lines")?;
        let worker = Worker::start(lines, Route::Duplex);
        *call = Some(Call {
            join,
            press: 0,
            place,
            other,
            worker,
            recorder: None,
            watched: None,
            heard: 0,
        });
        return Ok(join.to_string());
    }
    let c = call.as_mut().ok_or("no call")?;
    match args {
        ["together"] => {
            until(node, |v| {
                c.person(v).is_some()
                    && v.mine.as_ref().is_some_and(|m| {
                        m.sound == Sound::Running
                            && m.mic == Mic::Off
                            && m.film.is_some() == c.place.film.is_some()
                            && m.film.is_none_or(|film| film.waits.is_none())
                    })
            })
            .await?;
        }
        ["speak", n] => c.speak(id, node, n.parse().map_err(err)?).await?,
        ["hear", n] => c.hear(n.parse().map_err(err)?).await?,
        ["hush"] => {
            do_hush(id, c.join, 1, 1, c.press)?;
            c.gate(false).await?;
            until(node, |v| v.mine.as_ref().is_some_and(|m| m.mic == Mic::Off)).await?;
            // The worker deliberately sends even a late packet. The next
            // receipt and the final packet count must exclude it.
            // Give it a fresh timestamp so only the closed gate rejects it.
            let late = Act::Speak(u32::MAX - 1, vec![0; 40], node.voice().micros());
            c.worker.act(late).await;
        }
        ["press", playing, position] => {
            do_press_film(
                id,
                c.join,
                super::flag(playing)?,
                position.parse().map_err(err)?,
                film_clock_us(id)?,
                1000,
            )?;
        }
        ["step", count] => {
            let count: u64 = count.parse().map_err(err)?;
            // Give the node the speaker tick that renews film clock questions.
            c.worker.act(Act::Second).await;
            let view = until(node, |v| {
                c.person(v).is_some()
                    && v.mine
                        .as_ref()
                        .and_then(|m| m.film)
                        .is_some_and(|f| f.waits.is_none() && f.step.count >= count)
            })
            .await?;
            let s = view.mine.as_ref().unwrap().film.unwrap().step;
            // at_us is on the local clock of each player.
            return Ok(serde_json::json!([
                s.count,
                hex::encode(s.by.as_bytes()),
                s.join,
                s.playing,
                s.position_ms,
                s.speed()
            ])
            .to_string());
        }
        ["sign", percent] => {
            let percent = percent.parse().map_err(err)?;
            do_sign_film(id, c.join, Some(FilmSignDto::Loads), percent)?;
        }
        ["signed", percent] => {
            let sign = Sign::Loads(percent.parse().map_err(err)?);
            until(node, |v| c.person(v).is_some_and(|p| p.sign == Some(sign))).await?;
        }
        ["share"] => {
            drawn_only()?;
            let before = node.voice().view().borrow().notice;
            do_share_screen(id)?;
            let view = until(node, |v| {
                v.notice != before
                    || v.mine
                        .as_ref()
                        .and_then(|m| m.share.as_ref())
                        .is_some_and(|s| !s.picking)
            })
            .await?;
            if view.notice != before {
                return Err(view.reason.clone().unwrap_or_else(|| {
                    format!("screen ended before the offer: {:?}", view.notice)
                }));
            }
        }
        ["watch"] => c.watch(node).await?,
        ["sound", n] => return c.sound(node, Some(n.parse().map_err(err)?)).await,
        ["no-sound"] => return c.sound(node, None).await,
        ["hear-sound", n] => return c.hear_sound(node, Some(n.parse().map_err(err)?)).await,
        ["sound-off"] => return c.hear_sound(node, None).await,
        ["stop"] => {
            until(node, |v| {
                v.mine
                    .as_ref()
                    .and_then(|m| m.share.as_ref())
                    .is_some_and(|s| !s.picking && s.viewers == [c.other])
            })
            .await?;
            do_stop_share(id)?;
            until(node, |v| v.mine.as_ref().is_some_and(|m| m.share.is_none())).await?;
        }
        ["stopped"] => {
            let stream = c.watched.take().ok_or("never watched")?;
            until(node, |v| c.person(v).is_some_and(|p| p.shared.is_none())).await?;
            if node.voice().pictures(stream).is_some() {
                return Err("feed remained after Stop".into());
            }
        }
        ["leave"] => {
            do_leave_voice(id)?;
            until(node, |v| v.mine.is_none()).await?;
            let ended = c.worker.heard.wait_for(|h| h.ended).await.map_err(err)?;
            if ended.played.len() != c.heard {
                return Err(format!("unexpected packets: {:?}", ended.played));
            }
        }
        ["empty"] => {
            until(node, |v| {
                v.mine.is_none() && !v.places.contains_key(&c.place)
            })
            .await?;
            *call = None;
        }
        _ => return Err("unknown live command".into()),
    }
    Ok("null".into())
}
