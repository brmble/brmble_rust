//! The thread between the microphone and the network thread.
//!
//! It sleeps until the microphone has sound or the user wants something. **What the user wants goes
//! before the sound that waits**, so a restriction counts for everything that did not leave yet,
//! however late this thread is.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use brmble_device::{Backend, CaptureReader, Captured};
use brmble_engine::capture::{Capture, Format, Input, KeyConfig, Outgoing, Transmit, VoiceConfig};

use super::orders::Received;
use super::report::Board;
use crate::voice::{SendError, VoiceSender};
use crate::{AudioFormat, Time};

/// While sound is being sent and the microphone gives nothing for this long, the utterance ends.
/// Listeners then hear an end, and not a loss.
const GONE: Duration = Duration::from_millis(60);
/// Nothing to do without sound or orders.
const REST: Duration = Duration::from_secs(1);

pub(super) enum Order {
    /// The user may not be heard from now on.
    Silence,
    /// The user may be heard again, from this moment on.
    Speak(Time),
    Press(Time),
    Release(Time),
    /// The talk key went down. It counts as long as its [`Lease`](super::key::Lease) is renewed, and only
    /// if the [`Standing`](crate::voice::Standing) is still what it was then.
    Hold {
        at: Time,
        turns: u32,
        channel: u32,
    },
    Transmit(Transmit, Time),
    Voice(VoiceConfig),
    Key(KeyConfig),
    /// The best that the encoder may make. The limit of the server can ask for less.
    Format(Format),
}

pub(super) struct Sending {
    reader: CaptureReader,
    mouth: Mouth,
}

/// Everything behind the reader.
struct Mouth {
    capture: Capture,
    exit: Exit,
    orders: Received<Order>,
    /// The user does not want to be heard.
    silent: bool,
    /// As far as the session is known here, see [`Standing::turns`](crate::voice::Standing::turns).
    turns: u32,
    channel: u32,
    /// The talk key opened the microphone last.
    by_key: bool,
    limit: Option<u32>,
    wanted: Format,
    /// When the microphone gave something last.
    newest: Time,
    /// Then it gave nothing for so long that the utterance ended, and no other began since.
    is_gone: bool,
    stopped: bool,
}

/// The way to the network thread.
struct Exit {
    backend: Arc<dyn Backend>,
    voice: VoiceSender,
    board: Arc<Board>,
}

impl Exit {
    fn hand_over(&mut self, packet: Outgoing<'_>) {
        let length = Duration::from_millis(10) * packet.frames as u32;
        // `Stopped` is only possible when the call ends.
        let sent = self.voice.send(packet.sequence, packet.opus, packet.last);
        if sent == Err(SendError::QueueFull) {
            self.board.refused.fetch_add(1, Relaxed);
        }
        // The last one of an utterance is filled up with silence that nobody recorded.
        if !packet.last {
            let recorded = packet.recorded + length;
            self.board.waited.note(recorded, self.backend.now());
        }
    }
}

impl Sending {
    /// `silent` is what the user wants at the start.
    pub fn new(
        backend: Arc<dyn Backend>,
        reader: CaptureReader,
        capture: Capture,
        voice: VoiceSender,
        orders: Received<Order>,
        board: Arc<Board>,
        silent: bool,
    ) -> Self {
        let wanted = capture.config().format;
        let mut mouth = Mouth {
            capture,
            exit: Exit {
                backend,
                voice,
                board,
            },
            orders,
            silent,
            turns: 0,
            channel: 0,
            by_key: false,
            limit: None,
            wanted,
            newest: Time::ZERO,
            is_gone: false,
            stopped: false,
        };
        // There is no connection yet.
        mouth.decide(Time::ZERO);
        mouth.exit.board.put_format(wanted);
        Self { reader, mouth }
    }

    /// Runs until [`Orders::stop`](super::orders::Orders::stop), and ends the utterance then.
    pub fn run(mut self) {
        let _priority = self.mouth.exit.backend.raise_priority();
        while !self.mouth.stopped {
            let sending = self.mouth.capture.meter().sending;
            self.reader.wait(if sending { GONE / 2 } else { REST });
            self.round();
        }
    }

    /// Whether the thread would run now, for a test without it.
    #[cfg(test)]
    pub fn is_awake(&self) -> bool {
        self.reader.is_awake()
    }

    /// Does everything that there is to do. Nothing in here allocates, locks or waits.
    pub fn round(&mut self) {
        let mouth = &mut self.mouth;
        mouth.look();
        self.reader.read(|block| {
            mouth.look();
            mouth.hear(&block);
        });
        let period = self
            .reader
            .info()
            .map(|info| info.time(info.period as usize));
        mouth.finish(period.unwrap_or_default());
    }
}

impl Mouth {
    /// What changed since the last time.
    fn look(&mut self) {
        if self.orders.stopped() {
            self.stopped = true;
            self.silent = true;
            self.decide(Time::ZERO);
            return;
        }
        while let Some(order) = self.orders.next() {
            self.obey(order);
        }
        self.follow();
        let limit = self.exit.voice.standing().limit();
        if limit != self.limit {
            self.limit = limit;
            self.choose_format();
        }
        // The key thread hangs, or the computer was asleep.
        let now = self.exit.backend.now();
        if let Some(end) = self.exit.board.lease.expire(now) {
            self.release(end.since);
            if !end.is_known {
                self.exit.board.ask_for_notice(now);
            }
        }
    }

    /// Whether the server lets us speak, and where.
    fn follow(&mut self) {
        let turns = self.exit.voice.standing().turns();
        if turns != self.turns {
            let now = self.exit.backend.now();
            // Voice was impossible at some moment, also if it was possible before and is now. What
            // was recorded until here does not leave later.
            self.turns = 0;
            self.decide(now);
            self.turns = turns;
            self.decide(now);
        }
        let channel = self.exit.voice.standing().channel();
        if channel != self.channel {
            self.channel = channel;
            self.exit.board.lease.end();
            // Those in the other channel do not hear the rest of a sentence, not even its last word.
            if self.by_key {
                let now = self.exit.backend.now();
                let exit = &mut self.exit;
                self.capture.mute(&mut |packet| exit.hand_over(packet));
                self.cut(now);
                self.decide(now);
            }
        }
    }

    /// The key or the button went up. Who speaks now is heard to the end, but nobody knows that if the
    /// microphone gives nothing. The user was already told then that he is not heard, so that stays true.
    fn release(&mut self, at: Time) {
        let exit = &mut self.exit;
        let send = &mut |packet: Outgoing<'_>| exit.hand_over(packet);
        if self.is_gone {
            self.capture.cut(at, send);
        } else {
            self.capture.release(at, send);
        }
    }

    /// Ends what the talk key opened, whatever it does. That also counts for the last word after a key
    /// that went up already. A key that is still down does not open the microphone again.
    fn cut(&mut self, now: Time) {
        self.exit.board.lease.end();
        if self.by_key {
            let exit = &mut self.exit;
            self.capture.cut(now, &mut |packet| exit.hand_over(packet));
        }
    }

    fn obey(&mut self, order: Order) {
        // A release of the future would make every press before it too late.
        let latest = self.exit.backend.now();
        let board = self.exit.board.clone();
        match order {
            Order::Silence => {
                self.silent = true;
                self.decide(Time::ZERO);
            }
            Order::Speak(at) => {
                self.silent = false;
                self.decide(at.min(latest));
            }
            Order::Press(at) => {
                self.by_key = false;
                self.capture.press(at.min(latest));
            }
            Order::Release(at) => self.release(at.min(latest)),
            Order::Hold { at, turns, channel } => {
                // The server can have allowed it just now.
                self.follow();
                // What ends a hold can be faster than its order.
                if self.capture.is_muted() {
                    board.lease.end();
                // It can also be over before this thread saw it. Then there was nothing to end, and
                // the press and its last word would go to those who are here now.
                } else if (turns, channel) == (self.turns, self.channel) && board.lease.is_ours() {
                    self.by_key = true;
                    self.capture.press(at.min(latest));
                }
            }
            Order::Transmit(transmit, at) => {
                self.by_key = false;
                if board.lease.end() {
                    self.release(latest);
                }
                let exit = &mut self.exit;
                let send = &mut |packet: Outgoing<'_>| exit.hand_over(packet);
                self.capture.set_transmit(transmit, at.min(latest), send);
            }
            Order::Voice(voice) => self.capture.set_voice(voice),
            Order::Key(key) => self.capture.set_key(key),
            Order::Format(format) => {
                self.wanted = format;
                self.choose_format();
            }
        }
    }

    /// Opens or closes the capture. `at` only counts for opening.
    fn decide(&mut self, at: Time) {
        let possible = self.turns % 2 == 1;
        let now = self.exit.backend.now();
        match (possible && !self.silent, self.capture.is_muted()) {
            (true, true) => self.capture.unmute(at),
            (false, false) => {
                let exit = &mut self.exit;
                let send = &mut |packet: Outgoing<'_>| exit.hand_over(packet);
                self.capture.mute(send);
                self.cut(now);
            }
            _ => {}
        }
        // Whoever waits for this order may look at it as soon as it is done.
        let open = !self.capture.is_muted();
        self.exit.board.open.store(open, Relaxed);
        self.exit.board.put_meter(self.capture.meter());
    }

    fn choose_format(&mut self) {
        let wanted = AudioFormat {
            bitrate: self.wanted.bitrate,
            frames_per_packet: self.wanted.frames_per_packet,
        };
        let fitting = self
            .limit
            .map_or(wanted, |limit| wanted.quickest_within(limit));
        let format = Format {
            bitrate: fitting.bitrate,
            frames_per_packet: fitting.frames_per_packet,
        };
        self.capture.set_format(format);
        self.exit.board.put_format(format);
    }

    fn hear(&mut self, block: &Captured<'_>) {
        let now = self.exit.backend.now();
        let end = block.time + Duration::from_micros(block.samples.len() as u64 * 1000 / 48);
        self.exit.board.microphone.note(end, now);
        self.newest = now;
        let input = Input {
            samples: block.samples,
            time: block.time,
            arrived: now,
            lost: block.lost,
            first: block.first,
        };
        let exit = &mut self.exit;
        self.capture
            .push(&input, &mut |packet| exit.hand_over(packet));
        self.is_gone &= !self.capture.meter().sending;
        if self.capture.meter().speech {
            self.exit.board.hear(now);
        }
    }

    /// `period` is how often the microphone gives sound.
    fn finish(&mut self, period: Duration) {
        if self.capture.meter().sending {
            let now = self.exit.backend.now();
            if now.saturating_sub(self.newest) > GONE.max(3 * period) {
                let exit = &mut self.exit;
                self.capture.mute(&mut |packet| exit.hand_over(packet));
                self.decide(now);
                self.is_gone = true;
                self.exit.board.broken_off.fetch_add(1, Relaxed);
            }
        }
        self.exit.board.put_meter(self.capture.meter());
        self.exit.board.put_sent(self.capture.counters());
    }
}

/// The thread by hand, on a computer whose clock only moves when the test says so.
#[cfg(test)]
mod tests {
    use brmble_device::fake::{Fake, Spec};
    use brmble_device::{DeviceId, Direction, Driver, Selection, StreamConfig, capture};
    use brmble_engine::capture::CaptureConfig;
    use rtrb::Consumer;

    use super::*;
    use crate::call::orders::{Orders, orders};
    use crate::gate::Gate;
    use crate::voice::{OutgoingPacket, Standing, outgoing_queue};

    const STEP: Duration = Duration::from_millis(1);

    struct ByHand {
        fake: Arc<Fake>,
        device: DeviceId,
        driver: Driver,
        sending: Sending,
        orders: Orders<Order>,
        standing: Arc<Standing>,
        network: Consumer<OutgoingPacket>,
        /// Sequence, end of the utterance, and size of what was sent.
        sent: Vec<(u64, bool, usize)>,
    }

    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    /// A vowel that never ends.
    fn voice(time: f64) -> f32 {
        let phase = (time * 140.0).fract();
        let wave = |n: f64| (std::f64::consts::TAU * phase * n).sin() / n;
        (0.12 * (1..12).map(|n| wave(f64::from(n))).sum::<f64>()) as f32
    }

    impl ByHand {
        fn new(transmit: Transmit, silent: bool) -> Self {
            let fake = Fake::new(1);
            let device = fake.add(Direction::Capture, "microphone", Spec::default());
            fake.set_room(&device, voice);
            let config = StreamConfig {
                device: Selection::Fixed(device.clone()),
                ..StreamConfig::default()
            };
            let (driver, reader) = capture(fake.clone(), config, |_| {});
            let (orders, received) = orders(reader.waker());
            let (outgoing, network) = outgoing_queue();
            let standing = Arc::new(Standing::default());
            let voice = VoiceSender::new(
                outgoing,
                std::thread::current(),
                Arc::new(Gate::default()),
                standing.clone(),
            );
            let config = CaptureConfig {
                transmit,
                ..CaptureConfig::default()
            };
            let sending = Sending::new(
                fake.clone(),
                reader,
                Capture::new(config).unwrap(),
                voice,
                received,
                Arc::default(),
                silent,
            );
            Self {
                fake,
                device,
                driver,
                sending,
                orders,
                standing,
                network,
                sent: Vec::new(),
            }
        }

        fn online(transmit: Transmit) -> Self {
            let mut this = Self::new(transmit, false);
            this.standing.set_open(true);
            this.run(ms(200));
            this
        }

        /// With push-to-talk, and somebody who spoke for a moment already. The engine only knows a voice
        /// by the silence before it, for two seconds.
        fn speaking() -> Self {
            let mut this = Self::online(Transmit::PushToTalk);
            let begins = this.fake.now().as_secs_f64() + 0.8;
            let room = move |time| if time < begins { 0.0 } else { voice(time) };
            this.fake.set_room(&this.device, room);
            this.run(ms(900));
            assert_eq!(this.take(), []);
            assert!(this.sending.mouth.capture.meter().speech);
            this
        }

        fn round(&mut self) {
            self.sending.round();
            while let Ok(packet) = self.network.pop() {
                let size = packet.opus().len();
                self.sent.push((packet.sequence, packet.last, size));
            }
        }

        fn run(&mut self, time: Duration) {
            let end = self.fake.now() + time;
            while self.fake.now() < end {
                self.driver.step(self.fake.now());
                self.fake.advance(self.fake.now() + STEP);
                self.round();
            }
        }

        fn give(&self, order: Order) {
            assert!(self.orders.give(order).is_some());
        }

        fn take(&mut self) -> Vec<(u64, bool, usize)> {
            std::mem::take(&mut self.sent)
        }

        /// What was sent is one utterance that ended, or two and so on.
        fn check_ends(&mut self, count: usize) {
            let sent = self.take();
            assert_eq!(sent.last().map(|(_, last, _)| *last), Some(true));
            assert_eq!(sent.iter().filter(|(_, last, _)| *last).count(), count);
        }
    }

    #[test]
    fn sound_leaves_in_the_round_in_which_it_came() {
        let mut anna = ByHand::online(Transmit::Continuous);
        let sent = anna.take();
        assert!(sent.len() >= 15);
        for pair in sent.windows(2) {
            assert_eq!(pair[0].0 + 1, pair[1].0);
        }
        let waited = anna.sending.mouth.exit.board.waited.read();
        // A block of 3 ms does not end with a packet, and the steps of this test are 1 ms.
        assert!(waited.most <= 4.0, "{waited}");
    }

    /// An utterance ends in the middle of a packet, and the rest of that was not recorded yet.
    #[test]
    fn no_time_is_below_zero_with_a_good_device() {
        let mut anna = ByHand::online(Transmit::Continuous);
        for _ in 0..20 {
            anna.give(Order::Silence);
            anna.round();
            anna.give(Order::Speak(anna.fake.now()));
            anna.run(ms(33));
        }
        anna.fake.unplug(&anna.device);
        anna.run(ms(500));
        let board = &anna.sending.mouth.exit.board;
        for times in [board.microphone.read(), board.waited.read()] {
            assert!(times.count > 40 && times.impossible == 0, "{times}");
        }
    }

    #[test]
    fn nothing_leaves_without_a_connection() {
        let mut anna = ByHand::new(Transmit::Continuous, false);
        anna.run(ms(300));
        assert_eq!(anna.take(), []);
        anna.standing.set_open(true);
        anna.run(ms(100));
        assert!(!anna.take().is_empty());
        anna.standing.set_open(false);
        anna.round();
        anna.check_ends(1);
        anna.run(ms(100));
        assert_eq!(anna.take(), []);
    }

    /// The administrator mutes and unmutes between two rounds.
    #[test]
    fn a_short_interruption_begins_a_new_utterance() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.take();
        anna.standing.set_open(false);
        anna.standing.set_open(true);
        anna.round();
        anna.check_ends(1);
        anna.run(ms(50));
        assert!(!anna.take().is_empty());
    }

    #[test]
    fn silence_ends_the_utterance_and_lasts_until_the_user_speaks_again() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.take();
        // The sound of the next 5 ms is there before the thread looks, but the order goes first.
        anna.fake.advance(anna.fake.now() + ms(5));
        anna.give(Order::Silence);
        anna.round();
        anna.check_ends(1);
        // The connection comes and goes meanwhile.
        for open in [false, true] {
            anna.standing.set_open(open);
            anna.run(ms(100));
            assert_eq!(anna.take(), []);
        }
        anna.give(Order::Speak(anna.fake.now()));
        anna.run(ms(50));
        assert!(!anna.take().is_empty());
    }

    #[test]
    fn who_starts_muted_is_silent() {
        let mut anna = ByHand::new(Transmit::Continuous, true);
        anna.standing.set_open(true);
        anna.run(ms(300));
        assert_eq!(anna.take(), []);
        anna.give(Order::Speak(anna.fake.now()));
        anna.run(ms(50));
        assert!(!anna.take().is_empty());
    }

    #[test]
    fn the_key_and_the_way_of_sending_are_followed() {
        let mut anna = ByHand::online(Transmit::PushToTalk);
        assert_eq!(anna.take(), []);
        anna.give(Order::Press(anna.fake.now()));
        anna.run(ms(100));
        assert!(!anna.take().is_empty());
        anna.give(Order::Release(anna.fake.now()));
        anna.run(ms(300));
        anna.check_ends(1);
        anna.give(Order::Transmit(Transmit::Continuous, anna.fake.now()));
        anna.run(ms(100));
        assert!(!anna.take().is_empty());
    }

    /// What left after the key went up, in a room where somebody speaks all the time.
    #[derive(Debug)]
    struct Rest {
        /// How often there was more after the user was shown as silent.
        again: usize,
        /// When the last of it was recorded, in ms after the release. Up to 20 ms too much.
        until: Option<i64>,
    }

    /// The sound card hangs for this long, or the `whole` computer and with it the thread that sends. The
    /// key goes up this long after that began.
    fn release_during_a_hang(whole: bool, hang: u64, before: u64) -> Rest {
        let mut anna = ByHand::speaking();
        anna.give(Order::Press(anna.fake.now()));
        anna.run(ms(200));
        // Its last sample was recorded a moment ago, and the numbers go on with the time.
        let (newest, ..) = *anna.take().last().expect("the key opens the microphone");
        let zero = anna.fake.now();

        let (device, board) = (anna.device.clone(), anna.sending.mouth.exit.board.clone());
        anna.fake.delay(&device, ms(hang));
        let step = |anna: &mut ByHand, time: u64| {
            anna.driver.step(anna.fake.now());
            anna.fake.advance(anna.fake.now() + STEP);
            if !whole || time > hang {
                anna.round();
            }
        };
        for time in 0..before {
            step(&mut anna, time);
        }
        anna.take();
        let released = anna.fake.now();
        anna.give(Order::Release(released));
        let mut rest = Rest {
            again: 0,
            until: None,
        };
        let mut ended = true;
        let mut is_silent = !board.meter().sending;
        for time in before..hang.max(before) + 350 {
            step(&mut anna, time);
            for (sequence, last, _) in anna.take() {
                rest.again += usize::from(is_silent);
                is_silent = false;
                ended = last;
                let recorded = zero + ms(10) * (sequence - newest) as u32;
                rest.until = Some(recorded.as_millis() as i64 - released.as_millis() as i64);
            }
            is_silent = !board.meter().sending;
        }
        assert!(ended && is_silent, "{hang} ms, {before} ms: {rest:?}");
        let tail = KeyConfig::default().tail.as_millis() as i64;
        let until = rest.until.unwrap_or(i64::MIN);
        assert!(until <= tail + 20, "{hang} ms, {before} ms: {rest:?}");
        // The card works again, and so little was lost that it is still the same word.
        if hang <= 80 && before >= hang + 20 {
            assert!(until >= tail, "{hang} ms, {before} ms: {rest:?}");
        }
        rest
    }

    /// Whoever let go and is shown as silent stays silent, also when the last piece of sound comes later.
    #[test]
    fn a_card_that_hangs_at_the_release_does_not_open_the_microphone_again() {
        let mut again = Vec::new();
        for whole in [false, true] {
            for hang in [0, 40, 65, 80, 100, 120, 136, 200, 600] {
                for before in (0..=hang.min(200) + 20).step_by(10) {
                    let rest = release_during_a_hang(whole, hang, before);
                    // If the card worked again before the release, the sound of that moment may leave.
                    if rest.again > 0 && rest.until > Some(20) {
                        again.push((whole, hang, before, rest));
                    }
                }
            }
        }
        assert!(again.is_empty(), "{} times: {again:?}", again.len());
    }

    /// Whatever the sound card does, only a key opens the microphone.
    #[test]
    fn without_a_press_a_card_that_hangs_sends_nothing() {
        for hang in [0, 20, 40, 65, 100, 136, 200, 400, 1000] {
            let mut anna = ByHand::speaking();
            let device = anna.device.clone();
            for _ in 0..3 {
                anna.fake.delay(&device, ms(hang));
                anna.run(ms(hang + 300));
            }
            assert_eq!(anna.take(), [], "{hang} ms");
            // It would have been heard.
            anna.give(Order::Press(anna.fake.now()));
            anna.run(ms(100));
            assert!(!anna.take().is_empty());
        }
    }

    /// Every order has a time that is an hour too late. Then only the present counts.
    #[test]
    fn a_time_in_the_future_keeps_nobody_silent() {
        let mut anna = ByHand::online(Transmit::PushToTalk);
        let wrong = |anna: &ByHand| anna.fake.now() + ms(3_600_000);
        for _ in 0..2 {
            anna.give(Order::Press(wrong(&anna)));
            anna.run(ms(100));
            assert!(!anna.take().is_empty());
            anna.give(Order::Release(wrong(&anna)));
            anna.run(ms(300));
            anna.check_ends(1);
        }
        for transmit in [Transmit::Continuous, Transmit::PushToTalk] {
            anna.give(Order::Transmit(transmit, wrong(&anna)));
        }
        anna.run(ms(300));
        anna.take();
        anna.give(Order::Silence);
        anna.give(Order::Speak(wrong(&anna)));
        anna.give(Order::Press(anna.fake.now()));
        anna.run(ms(100));
        assert!(!anna.take().is_empty());
    }

    /// Also when it is the session that keeps the user silent.
    #[test]
    fn what_is_shown_is_what_the_engine_does() {
        let mut anna = ByHand::online(Transmit::Continuous);
        let board = anna.sending.mouth.exit.board.clone();
        let mut after = |act: &mut dyn FnMut(&mut ByHand)| {
            act(&mut anna);
            let before = board.open.load(Relaxed);
            anna.round();
            (before, board.open.load(Relaxed))
        };
        assert_eq!(after(&mut |anna| anna.give(Order::Silence)), (true, false));
        assert_eq!(
            after(&mut |anna| anna.standing.set_open(false)),
            (false, false)
        );
        let speak = &mut |anna: &mut ByHand| anna.give(Order::Speak(anna.fake.now()));
        assert_eq!(after(speak), (false, false));
        assert_eq!(
            after(&mut |anna| anna.standing.set_open(true)),
            (false, true)
        );
    }

    /// Whoever waited for the order looks before the round is over.
    #[test]
    fn nobody_is_shown_as_sending_after_the_end() {
        let mut anna = ByHand::online(Transmit::Continuous);
        let board = anna.sending.mouth.exit.board.clone();
        assert!(board.meter().sending);
        anna.give(Order::Silence);
        anna.sending.mouth.look();
        assert!(!board.meter().sending);
    }

    #[test]
    fn the_limit_of_the_server_counts_at_once() {
        let mut anna = ByHand::online(Transmit::Continuous);
        let usual = anna.take();
        assert!(usual.iter().all(|(_, _, size)| *size == 90));
        // As the documented default of the server: half of what we like.
        anna.standing.set_limit(64_000);
        anna.run(ms(200));
        let format = anna.sending.mouth.exit.board.format();
        let fitting = AudioFormat {
            bitrate: 72_000,
            frames_per_packet: 1,
        };
        let fitting = fitting.quickest_within(64_000);
        assert_eq!(format.bitrate, fitting.bitrate);
        let sent = anna.take();
        let bytes: usize = sent.iter().map(|(_, _, size)| size).sum();
        assert!(bytes as f64 <= 200.0 / 1000.0 * 64_000.0 / 8.0);
        // The user wants less than that.
        anna.give(Order::Format(Format {
            bitrate: 24_000,
            frames_per_packet: 1,
        }));
        anna.run(ms(100));
        assert_eq!(anna.sending.mouth.exit.board.format().bitrate, 24_000);
    }

    #[test]
    fn an_utterance_ends_when_the_microphone_disappears() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.take();
        let device = anna.device.clone();
        anna.fake.unplug(&device);
        anna.run(ms(200));
        anna.check_ends(1);
        let broken_off = anna.sending.mouth.exit.board.broken_off.load(Relaxed);
        assert_eq!(broken_off, 1);
        anna.fake.plug_in(&device);
        anna.run(ms(500));
        assert!(!anna.take().is_empty());
    }

    #[test]
    fn a_network_thread_that_hangs_costs_packets_and_nothing_else() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.take();
        for _ in 0..500 {
            anna.fake.advance(anna.fake.now() + STEP);
            anna.sending.round();
        }
        let refused = anna.sending.mouth.exit.board.refused.load(Relaxed);
        assert!((10..30).contains(&refused), "{refused}");
        anna.run(ms(100));
        assert!(anna.take().len() > 32);
    }

    #[test]
    fn the_end_of_the_call_ends_the_utterance() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.take();
        anna.orders.stop();
        anna.round();
        anna.check_ends(1);
        assert!(anna.sending.mouth.stopped);
    }

    #[test]
    fn it_stops_although_the_queue_is_full() {
        let anna = ByHand::online(Transmit::Continuous);
        while anna.orders.give(Order::Key(KeyConfig::default())).is_some() {}
        assert!(!anna.orders.stop_and_wait());
        let (sending, orders) = (anna.sending, anna.orders);
        let thread = std::thread::spawn(move || sending.run());
        let start = std::time::Instant::now();
        while !orders.stop_and_wait() {
            assert!(start.elapsed() < Duration::from_secs(10));
        }
        thread.join().unwrap();
        // The utterance was ended, although nobody read the packets before.
        let mut network = anna.network;
        let sent = std::iter::from_fn(|| network.pop().ok());
        assert!(sent.last().unwrap().last);
    }
}
