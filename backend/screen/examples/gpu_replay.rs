//! Offline input for tool/gpu-baseline.py. Pre-encode the same synthetic
//! group before starting each run. No capture, picker, transport or audio.
use lalia_screen::{Codec, Decoder, Drawn, Encoder, Feed, Image, RawFeed, Setting};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval};

#[unsafe(no_mangle)]
pub extern "C" fn lalia_replay(legacy: bool) -> *const RawFeed {
    let screen = Drawn {
        width: 1920,
        height: 1080,
        per_second: 60,
    };
    let setting = Setting {
        width: screen.width,
        height: screen.height,
        per_second: screen.per_second,
        kbit: 8000,
    };
    let at = |n| Duration::from_nanos(u64::from(n) * 1_000_000_000 / 60);
    let image = |n| Image::rgba(at(n), screen.width, screen.height, &screen.paint(n)).unwrap();
    let mut encoder = Encoder::new(setting, Codec::Software, &image(0)).unwrap();
    let group: Vec<_> = (0..120)
        .flat_map(|n| encoder.encode(&image(n)).unwrap())
        .collect();
    assert!(group[0].starts_group);
    let feed = Arc::new(Feed::default());
    let weak = Arc::downgrade(&feed);
    std::thread::Builder::new()
        .name("lalia-watch".into())
        .spawn(move || {
            let mut decoder = Decoder::new(Codec::Software).unwrap();
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(async {
                    let mut ticks = interval(at(1));
                    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
                    for n in 0.. {
                        ticks.tick().await;
                        let Some(feed) = weak.upgrade() else { break };
                        let mut picture = group[n as usize % group.len()].clone();
                        picture.at = at(n);
                        if legacy {
                            for shown in decoder.decode(&picture).unwrap() {
                                feed.put(shown);
                            }
                        } else {
                            decoder.decode_into(&picture, &feed).unwrap();
                        }
                    }
                });
        })
        .unwrap();
    RawFeed::give(feed)
}
