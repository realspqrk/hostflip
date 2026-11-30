//! Engine scenarios on a fake clock. Report bytes are the real captures from
//! docs/poc-linux-*.log (Bolt receiver, MX Mechanical in slot 2 with 1B04 = 8 and
//! 1814 = 9, MX Master 3S in slot 1 with 1814 = 10), with the PoC's swid 0xB replaced
//! by ours (0xC) where the report is a reply to us.

use super::*;

const L: LinkId = 0;
const RX_UID: &str = "C548:RX1";
const BT: LinkId = 1;
const MOUSE: DevKey = DevKey { link: L, devnum: 1 };
const KBD: DevKey = DevKey { link: L, devnum: 2 };
const KBD2: DevKey = DevKey { link: L, devnum: 3 };
const BT_MOUSE: DevKey = DevKey {
    link: BT,
    devnum: 0xFF,
};

// docs/poc-linux-follow.log
const PRESS_CH1: &str = "11 02 08 20 00 d1 01";
const RELEASE_CH1: &str = "11 02 08 20 00 d1 00";
const PRESS_CH3: &str = "11 02 08 20 00 d3 01";
const EVENT0_3_TO_1: &str = "11 02 09 00 02 00";
const KBD_DOWN: &str = "10 02 41 10 41 66 b3";
const KBD_UP: &str = "10 02 41 10 01 66 b3";
const MOUSE_DOWN: &str = "10 01 41 10 42 34 b0";
const MOUSE_UP: &str = "10 01 41 10 02 34 b0";
/// setCurrentHost(ch1) to the mouse, and its ack, with swid 0xC.
const FOLLOW_CH1: &str = "11 01 0a 1c 00";
const MOUSE_ACK: &str = "11 01 0a 1c 00";
/// The same reply for Options+'s swid 0xD (Windows): not ours.
const OPTIONS_ACK: &str = "11 01 0a 1d 00";

fn rep(hex: &str) -> Report {
    let b: Vec<u8> = hex
        .split_whitespace()
        .map(|x| u8::from_str_radix(x, 16).unwrap())
        .collect();
    Report::parse(&b).unwrap()
}

fn keyboard(version: u8, caps: Option<u8>) -> DeviceInfo {
    DeviceInfo {
        name: "MX Mechanical".into(),
        kind: Some(0),
        unit_id: Some(0x91AC_364B),
        protocol: (4, 5),
        change_host: Some(ChangeHost {
            index: 9,
            version,
            caps,
        }),
        firmware: Some("RBK68.03_B0010".into()),
        reprog: Some(8),
        host_switch_cids: vec![0x00D1, 0x00D2, 0x00D3],
        num_hosts: Some(3),
        current_host: Some(2),
        ..Default::default()
    }
}

fn mouse() -> DeviceInfo {
    DeviceInfo {
        name: "MX Master 3S".into(),
        kind: Some(3),
        unit_id: Some(0x1234_5678),
        firmware: Some("MPM25.01_B0021".into()),
        protocol: (4, 5),
        change_host: Some(ChangeHost {
            index: 10,
            version: 1,
            caps: None,
        }),
        reprog: Some(0x0B),
        num_hosts: Some(3),
        current_host: Some(2),
        ..Default::default()
    }
}

fn paired(serial: u32, kind: u8, wpid: u16, name: &str) -> Option<Paired> {
    Some(Paired {
        pairing: Pairing { kind, wpid, serial },
        codename: name.into(),
    })
}

fn online(paired: Option<Paired>, info: DeviceInfo) -> Inventory {
    Inventory {
        paired,
        state: Discovery::Online(info),
    }
}

struct Sim {
    e: Engine,
    t0: Instant,
    all: Vec<Output>,
}

impl Sim {
    fn new(cfg: Config) -> Sim {
        Sim {
            e: Engine::new(cfg),
            t0: Instant::now(),
            all: vec![],
        }
    }

    fn at(&self, ms: u64) -> Instant {
        self.t0 + Duration::from_millis(ms)
    }

    fn feed(&mut self, ms: u64, input: Input) -> Vec<Output> {
        let out = self.e.handle(self.at(ms), input);
        for o in &out {
            if let Output::Write(w) = o {
                // Rules 1 and 4: never write to a keyboard.
                assert!(
                    ![KBD, KBD2].contains(&DevKey {
                        link: w.link,
                        devnum: w.report.devnum()
                    }),
                    "write to a keyboard: {w:?}"
                );
            }
        }
        self.all.extend(out.clone());
        out
    }

    fn rx_on(&mut self, ms: u64, link: LinkId, hex: &str) -> Vec<Output> {
        let at = self.at(ms);
        self.feed(
            ms,
            Input::Report {
                link,
                at,
                report: rep(hex),
            },
        )
    }

    fn rx(&mut self, ms: u64, hex: &str) -> Vec<Output> {
        self.rx_on(ms, L, hex)
    }

    fn tick(&mut self, ms: u64) -> Vec<Output> {
        self.feed(ms, Input::Tick)
    }

    fn inventory(&mut self, ms: u64, key: DevKey, conn_gen: u64, inv: Inventory) -> Vec<Output> {
        self.feed(
            ms,
            Input::Inventory {
                key,
                conn_gen,
                result: inv,
            },
        )
    }

    fn last(&self) -> SwitchReport {
        self.e.status().last.clone().expect("a switch result")
    }
}

fn writes(out: &[Output]) -> Vec<Write> {
    out.iter()
        .filter_map(|o| match o {
            Output::Write(w) => Some(w.clone()),
            _ => None,
        })
        .collect()
}

fn hexes(out: &[Output]) -> Vec<String> {
    writes(out)
        .iter()
        .map(|w| w.report.hex()[..14].to_string())
        .collect()
}

fn arms(out: &[Output]) -> Vec<(DevKey, u64)> {
    out.iter()
        .filter_map(|o| match o {
            Output::Arm { key, conn_gen, .. } => Some((*key, *conn_gen)),
            _ => None,
        })
        .collect()
}

fn inventories(out: &[Output]) -> Vec<DevKey> {
    out.iter()
        .filter_map(|o| match o {
            Output::Inventory { key, .. } => Some(*key),
            _ => None,
        })
        .collect()
}

fn logged(out: &[Output], needle: &str) -> bool {
    out.iter()
        .any(|o| matches!(o, Output::Log(_, m) if m.contains(needle)))
}

/// Receiver opened, set up, both devices announced by fake arrivals, settled and
/// inventoried; the other slots swept empty. Time is 2000 ms afterwards.
fn ready_with(cfg: Config, kbd: DeviceInfo) -> Sim {
    let mut s = Sim::new(cfg);
    let out = s.feed(
        0,
        Input::LinkOpened {
            link: L,
            kind: LinkKind::Bolt,
            label: "Bolt receiver".into(),
            uid: RX_UID.into(),
            fresh: false,
        },
    );
    assert!(out.contains(&Output::SetupReceiver { link: L }));
    s.feed(
        10,
        Input::SetupDone {
            link: L,
            result: Ok("ok".into()),
        },
    );
    s.rx(20, MOUSE_UP);
    s.rx(21, KBD_UP);
    let inv = inventories(&s.tick(1021));
    assert_eq!(inv, vec![MOUSE, KBD]);
    s.inventory(
        1100,
        MOUSE,
        1,
        online(paired(0xCF92_191C, 2, 0xB034, "MX Master 3S"), mouse()),
    );
    let out = s.inventory(
        1150,
        KBD,
        1,
        online(paired(0x91AC_364B, 1, 0xB366, "MX MCHNCL"), kbd),
    );
    for (key, conn_gen) in arms(&out) {
        s.feed(
            1300,
            Input::Armed {
                key,
                conn_gen,
                result: Ok(()),
            },
        );
    }
    let swept = inventories(&s.tick(1510));
    assert_eq!(
        swept.iter().map(|k| k.devnum).collect::<Vec<_>>(),
        vec![3, 4, 5, 6]
    );
    for key in swept {
        s.inventory(
            1520,
            key,
            0,
            Inventory {
                paired: None,
                state: Discovery::Empty,
            },
        );
    }
    assert_eq!(s.e.status().state, State::Ready, "{}", s.e.status());
    assert_eq!(s.e.status().followers, vec!["MX Master 3S".to_string()]);
    s
}

fn ready() -> Sim {
    ready_with(Config::default(), keyboard(2, Some(0x01)))
}

#[test]
fn receiver_startup_inventory() {
    let mut s = Sim::new(Config::default());
    s.feed(
        0,
        Input::LinkOpened {
            link: L,
            kind: LinkKind::Bolt,
            label: "Bolt receiver".into(),
            uid: RX_UID.into(),
            fresh: false,
        },
    );
    assert_eq!(s.e.status().state, State::Discovering);
    let out = s.feed(
        10,
        Input::SetupDone {
            link: L,
            result: Ok("ok".into()),
        },
    );
    assert!(inventories(&out).is_empty(), "arrivals first");
    // Fake arrivals: mouse online, keyboard on another host (link-down flag).
    s.rx(20, MOUSE_UP);
    s.rx(21, KBD_DOWN);
    assert!(inventories(&s.tick(1019)).is_empty(), "settling");
    assert_eq!(inventories(&s.tick(1020)), vec![MOUSE]);
    // Sweep: slots without any 0x41 since setup; the keyboard said it is away.
    let swept: Vec<u8> = inventories(&s.tick(1510))
        .iter()
        .map(|k| k.devnum)
        .collect();
    assert_eq!(swept, vec![3, 4, 5, 6]);
    s.inventory(1600, MOUSE, 1, online(None, mouse()));
    for n in 3..=6 {
        s.inventory(
            1600,
            DevKey { link: L, devnum: n },
            0,
            Inventory {
                paired: None,
                state: Discovery::Empty,
            },
        );
    }
    assert_eq!(s.e.status().state, State::NoKeyboard);
    assert_eq!(s.e.next_deadline(), None);
}

#[test]
fn normal_switch_event0() {
    let mut s = ready();
    // Announcing keyboard (v2, getCapabilities bit 0): never armed.
    assert!(arms(&s.all).is_empty());
    // A press reported anyway (another app armed analytics) waits for event 0.
    assert!(
        writes(&s.rx(5000, PRESS_CH1)).is_empty(),
        "waits for event 0"
    );
    s.rx(5119, RELEASE_CH1);
    let out = s.rx(5127, EVENT0_3_TO_1);
    assert_eq!(hexes(&out), vec![FOLLOW_CH1]);
    let w = &writes(&out)[0];
    assert!(out.contains(&Output::Cancel {
        below: w.generation
    }));
    assert_eq!(w.deadline, s.at(5127) + Duration::from_secs(1));
    s.rx(5163, KBD_DOWN);
    s.rx(5500, OPTIONS_ACK);
    assert!(s.e.status().last.is_none(), "swid 0xD reply is not our ack");
    s.rx(5988, MOUSE_ACK);
    s.rx(6006, MOUSE_DOWN);
    s.tick(12_000);
    assert_eq!(hexes(&s.all), vec![FOLLOW_CH1]);
    let r = s.last();
    assert_eq!((r.outcome, r.to), (Outcome::Ok, 0));
    assert!(r.detail.contains("acked after 861 ms"), "{}", r.detail);
    // Still not armed on its next connection.
    s.rx(20_000, KBD_UP);
    let out = s.tick(21_000);
    assert_eq!(inventories(&out), vec![KBD]);
    let out = s.inventory(21_100, KBD, 2, online(None, keyboard(2, Some(1))));
    assert!(arms(&out).is_empty());
}

#[test]
fn silent_v2_keyboard_armed_until_event0() {
    // v2 with getCapabilities bit 0 clear (a K880 announces anyway): analytics is
    // armed until the first event 0 for this serial, then never again.
    let mut s = ready_with(Config::default(), keyboard(2, Some(0)));
    assert_eq!(arms(&s.all), vec![(KBD, 1)]);
    s.rx(5000, PRESS_CH1);
    s.rx(5119, RELEASE_CH1);
    assert_eq!(hexes(&s.rx(5127, EVENT0_3_TO_1)), vec![FOLLOW_CH1]);
    s.rx(5163, KBD_DOWN);
    s.rx(20_000, KBD_UP);
    assert_eq!(inventories(&s.tick(21_000)), vec![KBD]);
    let out = s.inventory(21_100, KBD, 2, online(None, keyboard(2, Some(0))));
    assert!(arms(&out).is_empty());
    assert_eq!(s.e.status().state, State::Ready);
}

#[test]
fn sleeping_mouse_ack_after_1s() {
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    // Nothing else is blocked meanwhile: another inventory goes out at once.
    s.rx(5100, "10 03 41 10 02 34 b0");
    s.rx(6000, MOUSE_ACK);
    assert_eq!(inventories(&s.tick(6100)), vec![KBD2]);
    s.tick(10_000);
    assert_eq!(writes(&s.all).len(), 1, "no retry");
    let r = s.last();
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.detail.contains("acked after 1000 ms"), "{}", r.detail);
}

#[test]
fn follower_already_on_target() {
    // A map that keeps the mouse on ch3 when the keyboard goes to ch1.
    let cfg = Config {
        maps: vec![SlotMap {
            follower: "cf92191c".into(),
            slots: vec![3, 2, 3],
        }],
        ..Config::default()
    };
    let mut s = ready_with(cfg, keyboard(2, Some(1)));
    let out = s.rx(5000, EVENT0_3_TO_1);
    assert!(writes(&out).is_empty());
    let r = s.last();
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.detail.contains("already on target"), "{}", r.detail);
}

#[test]
fn slot_map_changes_target() {
    let cfg = Config {
        maps: vec![SlotMap {
            follower: "CF92191C".into(),
            slots: vec![2, 1, 3],
        }],
        ..Config::default()
    };
    let mut s = ready_with(cfg, keyboard(2, Some(1)));
    assert_eq!(hexes(&s.rx(5000, EVENT0_3_TO_1)), vec!["11 01 0a 1c 01"]);
}

#[test]
fn current_channel_press_ignored() {
    let mut s = ready_with(Config::default(), keyboard(1, None));
    let out = s.rx(5000, PRESS_CH3);
    assert!(logged(&out, "current channel"));
    s.tick(6000);
    assert!(writes(&s.all).is_empty());
}

#[test]
fn from_equals_to_ignored() {
    let mut s = ready();
    let out = s.rx(5000, "11 02 09 00 02 02");
    assert!(logged(&out, "from == to"));
    s.tick(9000);
    assert!(writes(&s.all).is_empty());
    assert!(s.e.status().last.is_none());
}

#[test]
fn analytics_only_keyboard() {
    // CHANGE_HOST v1: no getCapabilities, never announces; analytics is the trigger.
    let mut s = ready_with(Config::default(), keyboard(1, None));
    assert_eq!(arms(&s.all), vec![(KBD, 1)]);
    s.rx(5000, PRESS_CH1);
    s.rx(5140, RELEASE_CH1);
    // The keyboard leaves before the 200 ms wait is over; the press still counts.
    s.rx(5183, KBD_DOWN);
    assert!(writes(&s.tick(5199)).is_empty());
    assert_eq!(hexes(&s.tick(5200)), vec![FOLLOW_CH1]);
    s.rx(6100, MOUSE_DOWN);
    assert_eq!(s.last().outcome, Outcome::Ok);
    assert_eq!(s.e.status().state, State::NoKeyboard);
}

#[test]
fn event0_and_analytics_duplicate() {
    // Short press: event 0 within the 200 ms wait wins, one write.
    let mut s = ready();
    s.rx(5000, PRESS_CH1);
    s.rx(5140, RELEASE_CH1);
    s.rx(5148, EVENT0_3_TO_1);
    s.tick(5300);
    assert_eq!(hexes(&s.all), vec![FOLLOW_CH1]);

    // Long hold: the key fires after 200 ms, the late event 0 is the same transition.
    let mut s = ready();
    s.rx(5000, PRESS_CH1);
    assert_eq!(hexes(&s.tick(5200)), vec![FOLLOW_CH1]);
    s.rx(5600, RELEASE_CH1);
    let out = s.rx(5608, EVENT0_3_TO_1);
    assert!(writes(&out).is_empty());
    assert!(logged(&out, "debounced"));
    s.rx(5900, MOUSE_ACK);
    assert_eq!(writes(&s.all).len(), 1);
    assert_eq!(s.last().outcome, Outcome::Ok);
}

#[test]
fn newer_transition_cancels_older() {
    let mut s = ready();
    let first = writes(&s.rx(5000, EVENT0_3_TO_1)).remove(0);
    let out = s.rx(5100, "11 02 09 00 02 01");
    // The newer write waits until the older one is no longer in flight.
    assert!(writes(&out).is_empty());
    let Some(&Output::Cancel { below }) = out.iter().find(|o| matches!(o, Output::Cancel { .. }))
    else {
        panic!("{out:?}")
    };
    assert!(below > first.generation);
    assert_eq!(s.last().outcome, Outcome::Cancelled);
    // The older write was still queued and is dropped at dispatch: no effect, and
    // the newer one goes out.
    let out = s.feed(
        5101,
        Input::WriteFailed {
            id: first.id,
            error: "cancelled".into(),
            dropped: true,
        },
    );
    let second = writes(&out).remove(0);
    assert_eq!(second.report.hex()[..14], *"11 01 0a 1c 01");
    assert_eq!(second.generation, below);
    // Only the newer transition retries, once.
    assert!(writes(&s.tick(8100)).is_empty());
    let retry = writes(&s.tick(8101));
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].report.hex()[..14], *"11 01 0a 1c 01");
    assert_eq!(retry[0].generation, second.generation);
    s.rx(8200, "11 01 0a 1c 01");
    assert_eq!(s.last().outcome, Outcome::Ok);
    assert_eq!(writes(&s.all).len(), 3);
}

#[test]
fn superseded_write_resolving_releases_waiting_switch() {
    // In flight past its window without ack: the waiting write goes out then.
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    assert!(writes(&s.rx(5100, "11 02 09 00 02 01")).is_empty());
    assert!(writes(&s.tick(7999)).is_empty());
    assert_eq!(hexes(&s.tick(8000)), vec!["11 01 0a 1c 01"]);
    s.rx(8500, "11 01 0a 1c 01");
    assert_eq!((s.last().to, s.last().outcome), (1, Outcome::Ok));

    // The follower leaves (for ch1) while ch2 waits: ch2 is not reported done.
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    s.rx(5100, "11 02 09 00 02 01");
    s.rx(5600, MOUSE_DOWN);
    let r = s.last();
    assert_eq!((r.to, r.outcome), (1, Outcome::Failed));
    assert!(r.detail.contains("left (for ch1)"), "{}", r.detail);
    s.tick(20_000);
    assert_eq!(writes(&s.all).len(), 1);

    // An error reply ends the older write: the waiting one is sent.
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    s.rx(5100, "11 02 09 00 02 01");
    assert_eq!(
        hexes(&s.rx(5200, "11 01 ff 0a 1c 08")),
        vec!["11 01 0a 1c 01"]
    );
}

#[test]
fn pause_cancels_queued_writes() {
    let mut s = ready_with(Config::default(), keyboard(1, None));
    // A press waiting for event 0 is dropped by Pause.
    s.rx(5000, PRESS_CH1);
    let out = s.feed(5050, Input::Pause);
    assert!(matches!(out[0], Output::Cancel { .. }));
    assert_eq!(s.e.status().state, State::Paused);
    s.tick(6000);
    assert!(writes(&s.all).is_empty());
    // An event while paused is not followed.
    s.rx(6100, RELEASE_CH1);
    let out = s.rx(7000, EVENT0_3_TO_1);
    assert!(writes(&out).is_empty() && logged(&out, "paused"));
    // A keyboard reconnecting while paused is re-armed only on resume.
    s.rx(8000, KBD_DOWN);
    s.rx(9000, KBD_UP);
    s.tick(10_000);
    let out = s.inventory(10_100, KBD, 2, online(None, keyboard(1, None)));
    assert!(arms(&out).is_empty());
    let out = s.feed(11_000, Input::Resume);
    assert_eq!(arms(&out), vec![(KBD, 2)]);

    // A transition in flight: Pause cancels its pending retry; sent writes persist.
    let mut s = ready();
    let w = writes(&s.rx(5000, EVENT0_3_TO_1)).remove(0);
    let out = s.feed(5500, Input::Pause);
    let Output::Cancel { below } = out[0] else {
        panic!("{out:?}")
    };
    assert!(below > w.generation);
    s.tick(20_000);
    assert_eq!(writes(&s.all).len(), 1, "no retry while paused");
    assert_eq!(s.last().outcome, Outcome::Cancelled);
}

#[test]
fn leader_reconnect_rearms_fallback_only() {
    let mut s = ready_with(Config::default(), keyboard(1, None));
    s.rx(5000, KBD_DOWN);
    s.rx(9000, KBD_UP);
    let out = s.tick(10_000);
    let Some(Output::Inventory {
        key,
        conn_gen,
        known_cids,
    }) = out.iter().find(|o| matches!(o, Output::Inventory { .. }))
    else {
        panic!("{out:?}")
    };
    assert_eq!((*key, *conn_gen), (KBD, 2));
    assert_eq!(known_cids.as_deref(), Some(&[0x00D1, 0x00D2, 0x00D3][..]));
    let out = s.inventory(10_100, KBD, 2, online(None, keyboard(1, None)));
    assert_eq!(arms(&out), vec![(KBD, 2)]);
    // A stale result of the previous connection is ignored.
    let out = s.inventory(10_200, KBD, 1, online(None, keyboard(1, None)));
    assert!(arms(&out).is_empty());

    // The keyboard leaves while its inventory runs: the late result does not bring
    // it back online.
    s.rx(20_000, KBD_DOWN);
    s.rx(21_000, KBD_UP);
    assert_eq!(inventories(&s.tick(22_000)), vec![KBD]);
    s.rx(22_050, KBD_DOWN);
    let out = s.inventory(22_100, KBD, 3, online(None, keyboard(1, None)));
    assert!(arms(&out).is_empty());
    assert_eq!(s.e.status().state, State::NoKeyboard);
}

#[test]
fn event0_during_settle_triggers() {
    let mut s = ready();
    s.rx(5000, KBD_DOWN);
    s.rx(9000, KBD_UP);
    // Re-inventory is due at 10_000; the cached indexes decode the event earlier.
    assert_eq!(hexes(&s.rx(9300, EVENT0_3_TO_1)), vec![FOLLOW_CH1]);
}

#[test]
fn two_leaders_no_follow() {
    let mut s = ready();
    s.rx(3000, "10 03 41 10 01 4f b3");
    s.tick(4000);
    let mut k880 = keyboard(1, None);
    k880.name = "K880".into();
    s.inventory(4100, KBD2, 1, online(None, k880));
    assert_eq!(s.e.status().state, State::TwoKeyboards);
    let out = s.rx(5000, EVENT0_3_TO_1);
    assert!(writes(&out).is_empty());
    assert_eq!(s.last().outcome, Outcome::NotFollowed);
}

#[test]
fn ble_follower_leaves_without_ack() {
    let mut s = ready();
    let out = s.feed(
        3000,
        Input::LinkOpened {
            link: BT,
            kind: LinkKind::Direct,
            label: "direct MX Anywhere 3".into(),
            uid: "B034:bt-mouse".into(),
            fresh: false,
        },
    );
    assert_eq!(inventories(&out), vec![BT_MOUSE]);
    let mut m = mouse();
    m.name = "MX Anywhere 3".into();
    s.inventory(3100, BT_MOUSE, 1, online(None, m));
    let out = s.rx(5000, EVENT0_3_TO_1);
    let w = writes(&out);
    assert_eq!(w.len(), 2);
    assert_eq!(
        (w[1].link, w[1].report.hex()[..14].to_string()),
        (BT, "11 ff 0a 1c 00".into())
    );
    s.rx(5900, MOUSE_ACK);
    s.feed(
        6200,
        Input::LinkClosed {
            link: BT,
            reason: "read: device gone".into(),
        },
    );
    let r = s.last();
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.detail.contains("left after 1200 ms"), "{}", r.detail);
    s.tick(20_000);
    assert_eq!(writes(&s.all).len(), 2);
}

#[test]
fn one_retry_only_while_follower_linked() {
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    assert_eq!(hexes(&s.tick(8000)), vec![FOLLOW_CH1], "retry after 3 s");
    assert!(writes(&s.tick(11_000)).is_empty());
    assert_eq!(s.last().outcome, Outcome::Failed);
    assert_eq!(writes(&s.all).len(), 2);

    // An error reply (busy) retries at once; a second error fails.
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    assert_eq!(hexes(&s.rx(5100, "11 01 ff 0a 1c 08")), vec![FOLLOW_CH1]);
    s.rx(5200, "11 01 ff 0a 1c 08");
    assert_eq!(s.last().outcome, Outcome::Failed);

    // A follower that drops its link before the window ends is not retried.
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    s.rx(7000, MOUSE_DOWN);
    s.tick(20_000);
    assert_eq!(writes(&s.all).len(), 1);
    assert_eq!(s.last().outcome, Outcome::Ok);
}

#[test]
fn sleeping_device_rediscovered_on_activity() {
    let mut s = ready();
    s.rx(3000, "10 03 41 10 02 34 b0");
    s.tick(4000);
    s.inventory(
        4100,
        KBD2,
        1,
        Inventory {
            paired: None,
            state: Discovery::Unreachable("timeout".into()),
        },
    );
    assert!(inventories(&s.tick(9000)).is_empty(), "no polling");
    // Traffic from it (e.g. Solaar talking to it) means it is awake.
    s.rx(9500, "11 03 05 1b 67 ab");
    assert_eq!(inventories(&s.tick(10_500)), vec![KBD2]);
}

#[test]
fn follower_returning_during_settle_follows_again() {
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    s.rx(5100, KBD_DOWN);
    s.rx(5500, MOUSE_DOWN);
    // Both come back on this host (ch3); the mouse's cached ch1 is stale now.
    s.rx(9000, KBD_UP);
    s.rx(9010, MOUSE_UP);
    assert_eq!(
        hexes(&s.rx(9300, EVENT0_3_TO_1)),
        vec![FOLLOW_CH1],
        "returned mouse is on unknown host until re-inventory, not on cached ch1"
    );
}

#[test]
fn paired_keyboard_without_type_is_never_a_follower() {
    let mut s = ready();
    s.rx(3000, "10 03 41 10 01 4f b3");
    s.tick(4000);
    // DEVICE_NAME and REPROG unreadable; the Bolt pairing says keyboard.
    let mut incomplete = keyboard(2, Some(1));
    incomplete.kind = None;
    incomplete.host_switch_cids.clear();
    incomplete.reprog = None;
    s.inventory(
        4100,
        KBD2,
        1,
        online(paired(0x1111_1111, 1, 0xB34F, "Keyboard"), incomplete),
    );
    let out = s.rx(5000, EVENT0_3_TO_1);
    assert!(
        writes(&out).iter().all(|w| w.report.devnum() != 3),
        "paired keyboard was sent setCurrentHost"
    );
    assert_eq!(s.last().outcome, Outcome::NotFollowed);
}

#[test]
fn keyboard_identity_survives_partial_reinventory() {
    // Unifying-like (no pairing data): identified as a keyboard once; a later
    // inventory that cannot read its type keeps it a keyboard.
    let mut s = ready();
    s.rx(3000, "10 03 41 10 01 4f b3");
    s.tick(4000);
    let mut k = keyboard(2, Some(1));
    k.unit_id = Some(0x2222_2222);
    s.inventory(4100, KBD2, 1, online(None, k.clone()));
    s.rx(4200, "10 03 41 10 41 4f b3");
    s.rx(4300, "10 03 41 10 01 4f b3");
    s.tick(5300);
    k.kind = None;
    k.host_switch_cids.clear();
    k.reprog = None;
    s.inventory(5400, KBD2, 2, online(None, k));
    assert_eq!(s.e.status().state, State::TwoKeyboards);

    // A device of unknown type with CHANGE_HOST and no pairing data: neither role.
    let mut s = ready();
    s.rx(3000, "10 03 41 10 01 4f b3");
    s.tick(4000);
    let mut unknown = mouse();
    unknown.name = "?".into();
    unknown.kind = None;
    let out = s.inventory(4100, KBD2, 1, online(None, unknown));
    assert!(logged(&out, "type unknown"));
    let out = s.rx(5000, EVENT0_3_TO_1);
    assert_eq!(
        hexes(&out),
        vec![FOLLOW_CH1],
        "only the known mouse follows"
    );
}

#[test]
fn late_ack_of_superseded_switch_does_not_complete_newer_target() {
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    // A second switch while the first setCurrentHost is in flight waits for it.
    let out = s.rx(5100, "11 02 09 00 02 01");
    assert!(writes(&out).is_empty(), "one setCurrentHost in flight");
    // The ack can only be the ch1 write's.
    s.rx(5200, MOUSE_ACK);
    let r = s.last();
    assert_eq!(r.to, 1);
    assert_ne!(
        r.outcome,
        Outcome::Ok,
        "ack for ch1 falsely completes the ch2 transition"
    );
    assert_eq!(writes(&s.all).len(), 1);
}

#[test]
fn queued_ack_is_processed_before_retry_timer() {
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    // The driver resumes at 8.5 s with a report read at 6 s and an ack read at 7 s:
    // neither may advance timers past its own receipt time.
    let out = s.feed(
        8500,
        Input::Report {
            link: L,
            at: s.at(6000),
            report: rep("11 02 08 2d 00 d1 00"),
        },
    );
    assert!(
        writes(&out).is_empty(),
        "retry emitted ahead of a queued ack"
    );
    s.feed(
        8501,
        Input::Report {
            link: L,
            at: s.at(7000),
            report: rep(MOUSE_ACK),
        },
    );
    assert!(writes(&s.tick(8502)).is_empty());
    assert_eq!(writes(&s.all).len(), 1);
    assert_eq!(s.last().outcome, Outcome::Ok);

    // A retry already handed to the reader is revoked when the ack arrives.
    let mut s = ready();
    s.rx(5000, EVENT0_3_TO_1);
    let retry = writes(&s.tick(8000)).remove(0);
    let out = s.rx(8005, MOUSE_ACK);
    assert!(out.contains(&Output::Revoke { id: retry.id }), "{out:?}");
    assert_eq!(s.last().outcome, Outcome::Ok);
}

#[test]
fn direct_keyboard_departure_keeps_pending_press() {
    let mut s = ready();
    s.rx(2500, KBD_DOWN);
    s.feed(
        3000,
        Input::LinkOpened {
            link: BT,
            kind: LinkKind::Direct,
            label: "BLE keyboard".into(),
            uid: "B366:bt-kbd".into(),
            fresh: false,
        },
    );
    s.inventory(3100, BT_MOUSE, 1, online(None, keyboard(1, None)));
    s.rx_on(5000, BT, "11 ff 08 20 00 d1 01");
    // The keyboard leaves 180 ms after its press (before the 200 ms wait is over).
    s.feed(
        5180,
        Input::LinkClosed {
            link: BT,
            reason: "keyboard switched away".into(),
        },
    );
    assert_eq!(
        hexes(&s.tick(5200)),
        vec![FOLLOW_CH1],
        "direct link teardown lost the pending press"
    );
}

/// The cache a previous run of `ready()` leaves behind.
fn saved_cache() -> Vec<CachedDevice> {
    let s = ready();
    s.all
        .iter()
        .rev()
        .find_map(|o| match o {
            Output::SaveCache(v) => Some(v.clone()),
            _ => None,
        })
        .expect("inventory saved the cache")
}

/// App start: receiver opened and set up, both devices arrive; the keyboard's
/// event 0 comes 59 ms after its link-up, long before settle + inventory.
fn start_and_switch(cache: Vec<CachedDevice>) -> (Sim, Vec<Output>) {
    let mut s = Sim::new(Config::default());
    s.e.load_cache(cache);
    s.feed(
        0,
        Input::LinkOpened {
            link: L,
            kind: LinkKind::Bolt,
            label: "Bolt receiver".into(),
            uid: RX_UID.into(),
            fresh: false,
        },
    );
    s.feed(
        10,
        Input::SetupDone {
            link: L,
            result: Ok("ok".into()),
        },
    );
    s.rx(20, MOUSE_UP);
    s.rx(21, KBD_UP);
    let out = s.rx(80, EVENT0_3_TO_1);
    (s, out)
}

#[test]
fn cache_written_after_inventory() {
    let c = saved_cache();
    let serials: Vec<(&str, u8, Option<u16>)> = c
        .iter()
        .map(|e| (e.serial.as_str(), e.devnum, e.wpid))
        .collect();
    assert_eq!(
        serials,
        vec![("91AC364B", 2, Some(0xB366)), ("CF92191C", 1, Some(0xB034))]
    );
    assert!(
        c.iter()
            .all(|e| e.link == RX_UID && e.info.current_host.is_none())
    );
    assert_eq!(c[0].firmware, "RBK68.03_B0010");
    assert_eq!(c[0].pairing_kind, Some(1));
}

#[test]
fn cached_keyboard_follows_right_after_start() {
    let (mut s, out) = start_and_switch(saved_cache());
    assert!(logged(&s.all, "identified from cache"));
    assert_eq!(hexes(&out), vec![FOLLOW_CH1], "{out:?}");
    s.rx(500, MOUSE_DOWN);
    assert_eq!(s.last().outcome, Outcome::Ok);
    // Settle + inventory still run for the keyboard (the mouse has left).
    assert_eq!(inventories(&s.tick(1021)), vec![KBD]);
    let out = s.inventory(
        1100,
        KBD,
        1,
        online(
            paired(0x91AC_364B, 1, 0xB366, "MX MCHNCL"),
            keyboard(2, Some(1)),
        ),
    );
    assert!(
        !out.iter().any(|o| matches!(o, Output::SaveCache(_))),
        "confirmed entry is not rewritten"
    );
}

#[test]
fn uncached_keyboard_switch_logged_as_missed() {
    let (s, out) = start_and_switch(vec![]);
    assert!(writes(&out).is_empty());
    assert!(
        logged(
            &out,
            "missed switch: device not identified yet (settling, inventory in"
        ),
        "{out:?}"
    );
    assert!(logged(&out, "ch3 -> ch1"));
    assert_eq!(s.e.status().state, State::Discovering);
}

#[test]
fn cache_entry_of_another_device_in_the_slot_is_not_used() {
    let mut c = saved_cache();
    for e in &mut c {
        e.wpid = Some(0x4082); // another product paired into the slots since
    }
    let (_, out) = start_and_switch(c);
    assert!(writes(&out).is_empty());
    assert!(logged(&out, "missed switch"));
}

#[test]
fn cache_mismatch_replaced_at_inventory() {
    let mut c = saved_cache();
    c[0].firmware = "RBK67.00_B0001".into(); // keyboard updated since
    let (mut s, _) = start_and_switch(c);
    s.rx(200, KBD_UP);
    assert_eq!(inventories(&s.tick(1200)), vec![MOUSE, KBD]);
    let out = s.inventory(
        1250,
        KBD,
        2,
        online(
            paired(0x91AC_364B, 1, 0xB366, "MX MCHNCL"),
            keyboard(2, Some(1)),
        ),
    );
    assert!(logged(&out, "does not match the device"), "{out:?}");
    let saved = out
        .iter()
        .find_map(|o| match o {
            Output::SaveCache(v) => Some(v.clone()),
            _ => None,
        })
        .expect("cache rewritten");
    assert_eq!(saved[0].firmware, "RBK68.03_B0010");
}

#[test]
fn cache_entry_without_wpid_not_used_on_receiver_slot() {
    // An entry saved without a wireless PID cannot tell which device it was: a
    // keyboard paired into the slot since must not inherit a mouse's identity.
    let mut c = saved_cache();
    for e in &mut c {
        e.wpid = None;
    }
    let (s, out) = start_and_switch(c);
    assert!(!logged(&s.all, "identified from cache"));
    assert!(writes(&out).is_empty());
    assert!(logged(&out, "missed switch"));
}

#[test]
fn unifying_slot_reused_by_mouse_drops_keyboard_identity() {
    let mut s = ready();
    s.rx(3000, "10 03 41 10 01 4f b3");
    s.tick(4000);
    let mut k = keyboard(2, Some(1));
    k.unit_id = Some(0x2222_2222);
    s.inventory(4100, KBD2, 1, online(None, k));
    assert_eq!(s.e.status().state, State::TwoKeyboards);
    // The keyboard is unpaired, a mouse paired into its slot (Unifying: no pairing
    // data, only the unit id tells them apart).
    s.rx(4200, "10 03 41 10 41 4f b3");
    s.rx(4300, "10 03 41 10 02 82 40");
    s.tick(5300);
    let mut m = mouse();
    m.name = "M720".into();
    m.unit_id = Some(0x3333_3333);
    s.inventory(5400, KBD2, 2, online(None, m));
    assert_eq!(s.e.status().state, State::Ready, "{}", s.e.status());
    assert_eq!(
        s.e.status().followers,
        vec!["MX Master 3S".to_string(), "M720".to_string()]
    );
}

#[test]
fn keyboard_identity_survives_reinventory_without_unit_id() {
    let mut s = ready();
    s.rx(3000, "10 03 41 10 01 4f b3");
    s.tick(4000);
    let mut k = keyboard(2, Some(1));
    k.unit_id = Some(0x2222_2222);
    s.inventory(4100, KBD2, 1, online(None, k.clone()));
    s.rx(4200, "10 03 41 10 41 4f b3");
    s.rx(4300, "10 03 41 10 01 4f b3");
    s.tick(5300);
    k.kind = None;
    k.unit_id = None;
    k.host_switch_cids.clear();
    k.reprog = None;
    s.inventory(5400, KBD2, 2, online(None, k));
    assert_eq!(s.e.status().state, State::TwoKeyboards);
}

const UNIFYING_UID: &str = "C52B:RX2";

/// Unifying receiver (no pairing data) with the mouse in slot 1, inventoried.
fn unifying_mouse(cache: Vec<CachedDevice>) -> Sim {
    let mut s = Sim::new(Config::default());
    s.e.load_cache(cache);
    s.feed(
        0,
        Input::LinkOpened {
            link: L,
            kind: LinkKind::Unifying,
            label: "Unifying receiver".into(),
            uid: UNIFYING_UID.into(),
            fresh: false,
        },
    );
    s.feed(
        10,
        Input::SetupDone {
            link: L,
            result: Ok("ok".into()),
        },
    );
    s.rx(20, MOUSE_UP);
    assert_eq!(inventories(&s.tick(1020)), vec![MOUSE]);
    s.inventory(1100, MOUSE, 1, online(None, mouse()));
    s
}

/// Direct (BLE) mouse, inventoried right after its link opened.
fn direct_mouse(cache: Vec<CachedDevice>) -> Sim {
    let mut s = Sim::new(Config::default());
    s.e.load_cache(cache);
    let out = s.feed(
        0,
        Input::LinkOpened {
            link: BT,
            kind: LinkKind::Direct,
            label: "direct MX Master 3S".into(),
            uid: "B034:bt-mouse".into(),
            fresh: false,
        },
    );
    assert_eq!(inventories(&out), vec![BT_MOUSE]);
    s.inventory(100, BT_MOUSE, 1, online(None, mouse()));
    s
}

fn last_saved(s: &Sim) -> Vec<CachedDevice> {
    s.all
        .iter()
        .rev()
        .find_map(|o| match o {
            Output::SaveCache(v) => Some(v.clone()),
            _ => None,
        })
        .expect("inventory saved the cache")
}

#[test]
fn unifying_cache_hit_confirmed_by_inventory_is_kept() {
    let c = last_saved(&unifying_mouse(vec![]));
    assert_eq!(
        c.iter()
            .map(|e| (e.serial.as_str(), e.wpid))
            .collect::<Vec<_>>(),
        vec![("12345678", Some(0xB034))]
    );
    let s = unifying_mouse(c.clone());
    assert!(logged(&s.all, "identified from cache"));
    assert!(!logged(&s.all, "does not match"), "{:?}", s.all);
    assert_eq!(s.e.cache.values().cloned().collect::<Vec<_>>(), c);
    assert!(
        s.all
            .iter()
            .all(|o| !matches!(o, Output::SaveCache(v) if v != &c)),
        "confirmed entry dropped"
    );
}

#[test]
fn direct_cache_hit_confirmed_by_inventory_is_kept() {
    let c = last_saved(&direct_mouse(vec![]));
    assert_eq!(
        c.iter()
            .map(|e| (e.serial.as_str(), e.wpid))
            .collect::<Vec<_>>(),
        vec![("12345678", None)]
    );
    let s = direct_mouse(c.clone());
    assert!(logged(&s.all, "identified from cache"));
    assert!(!logged(&s.all, "does not match"), "{:?}", s.all);
    assert_eq!(s.e.cache.values().cloned().collect::<Vec<_>>(), c);
    assert!(
        s.all
            .iter()
            .all(|o| !matches!(o, Output::SaveCache(v) if v != &c)),
        "confirmed entry dropped"
    );
}
