//! The thread between the microphone and the network thread.
//!
//! It sleeps until the microphone has sound or the user wants something. **What the user wants goes
//! before the sound that waits**, so a restriction counts for everything that did not leave yet,
//! however late this thread is.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use brmble_device::{Backend, CaptureReader, Captured};
#[cfg(test)]
use brmble_engine::capture::CaptureConfig;
use brmble_engine::capture::{Capture, Format, Input, KeyConfig, Outgoing, Transmit, VoiceConfig};

use super::SendCopies;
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
    /// The user may be heard again, from this moment on, with this permission of the [`Gate`](crate::gate::Gate).
    Speak(Time, u64),
    Press(Time),
    Release(Time),
    /// The talk key went down. It counts as long as its [`Lease`](super::key::Lease) is renewed, and only
    /// if the [`Standing`](crate::voice::Standing) is still what it was then.
    Hold {
        at: Time,
        turns: u32,
        channel: u32,
    },
    /// Always with what opens the microphone by voice, so that both change at the same moment.
    Transmit(Transmit, VoiceConfig, Time),
    Voice(VoiceConfig),
    /// Noise suppression, on or off.
    Suppress(bool),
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
    copies: SendCopies,
    /// The server misses much.
    much_is_lost: bool,
    over_udp: bool,
    /// When the microphone gave something last.
    newest: Time,
    /// It can give nothing for this long.
    longest: Duration,
    /// Once it gave nothing for longer. Since then nobody was heard, and nobody pressed the key while there
    /// was sound.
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
        // Before it leaves, or it could arrive before that.
        self.board.put_handed(packet.sequence, self.backend.now());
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
    #[cfg(test)]
    pub fn config(&self) -> CaptureConfig {
        *self.mouth.capture.config()
    }

    #[cfg(test)]
    pub fn voice(&mut self) -> &mut VoiceSender {
        &mut self.mouth.exit.voice
    }

    /// `silent` is what the user wants at the start.
    pub fn new(
        backend: Arc<dyn Backend>,
        reader: CaptureReader,
        capture: Capture,
        mut voice: VoiceSender,
        orders: Received<Order>,
        board: Arc<Board>,
        silent: bool,
    ) -> Self {
        // Until the first order to speak.
        voice.speak_with(voice.newest_permission());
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
            copies: SendCopies::Never,
            much_is_lost: false,
            over_udp: false,
            newest: Time::ZERO,
            longest: GONE,
            is_gone: false,
            stopped: false,
        };
        // There is no connection yet.
        mouth.decide(Time::ZERO);
        mouth.exit.board.put_format(wanted);
        Self { reader, mouth }
    }

    pub fn with_copies(mut self, copies: SendCopies) -> Self {
        self.mouth.copies = copies;
        self.mouth.choose_format();
        self
    }

    /// Runs until [`Orders::stop`](super::orders::Orders::stop), and ends the utterance then.
    pub fn run(mut self) {
        let _priority = self.mouth.exit.backend.raise_priority();
        while !self.mouth.stopped {
            self.reader.wait(self.mouth.pause());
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
        // Before the orders. If a packet left after one that was thrown away, what threw that away is among them.
        let (left, _) = self.exit.voice.left_and_made();
        self.look_at_orders();
        let (_, made) = self.exit.voice.left_and_made();
        self.capture.all_left_but(made.saturating_sub(left));
    }

    fn look_at_orders(&mut self) {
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
        let standing = self.exit.voice.standing();
        let news = (standing.limit(), standing.copies(), standing.is_over_udp());
        if news != (self.limit, self.much_is_lost, self.over_udp) {
            (self.limit, self.much_is_lost, self.over_udp) = news;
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

    /// The key or the button went up. Who speaks now is heard to the end. But if the microphone gave nothing
    /// for a while and the user is shown as silent, that stays true.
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
            Order::Speak(at, permission) => {
                self.exit.voice.speak_with(permission);
                self.silent = false;
                self.decide(at.min(latest));
            }
            Order::Press(at) => {
                self.by_key = false;
                self.forget_a_break(at.min(latest));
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
                    self.forget_a_break(at.min(latest));
                    self.capture.press(at.min(latest));
                    // What ended every press until then can be faster too. Without this the key would be
                    // down for nothing, and nobody would know.
                    if !self.capture.is_down() {
                        board.lease.refuse(at);
                    }
                }
            }
            Order::Transmit(transmit, voice, at) => {
                self.capture.set_voice(voice);
                self.by_key = false;
                if board.lease.end() {
                    self.release(latest);
                }
                let exit = &mut self.exit;
                let send = &mut |packet: Outgoing<'_>| exit.hand_over(packet);
                self.capture.set_transmit(transmit, at.min(latest), send);
            }
            Order::Voice(voice) => self.capture.set_voice(voice),
            Order::Suppress(on) => self.capture.set_noise_suppression(on),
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
            copies: false,
        };
        let format = match self.copies {
            SendCopies::Always if self.over_udp => format.against_loss(),
            SendCopies::AgainstLoss if self.much_is_lost => format.against_loss(),
            _ => format,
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

    /// How long the thread sleeps if nothing wakes it.
    fn pause(&self) -> Duration {
        if self.capture.meter().sending {
            GONE / 2
        } else if self.is_gone {
            REST
        } else {
            // Until the microphone gave nothing for too long. Somebody can press the key and let go meanwhile.
            let over = self.newest + self.longest + Duration::from_millis(1);
            let left = over.saturating_sub(self.exit.backend.now());
            left.max(Duration::from_millis(1))
        }
    }

    /// The key or the button goes down. If there is sound at that moment, an old break is over.
    fn forget_a_break(&mut self, at: Time) {
        self.is_gone &= at.saturating_sub(self.newest) > self.longest;
    }

    /// If the microphone gave nothing for too long, the user is silent, and stays that if his key is up.
    fn look_for_a_break(&mut self, now: Time) {
        if now.saturating_sub(self.newest) <= self.longest {
            return;
        }
        if self.capture.meter().sending {
            let exit = &mut self.exit;
            self.capture.mute(&mut |packet| exit.hand_over(packet));
            self.decide(now);
            self.exit.board.broken_off.fetch_add(1, Relaxed);
        }
        self.capture.end_last_word();
        self.is_gone = true;
    }

    /// `period` is how often the microphone gives sound.
    fn finish(&mut self, period: Duration) {
        self.longest = GONE.max(3 * period);
        self.look_for_a_break(self.exit.backend.now());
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
        gate: Arc<Gate>,
        network: Consumer<OutgoingPacket>,
        /// When the thread wakes up by itself, see [`ByHand::step`].
        due: Time,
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
            let (standing, gate) = (Arc::new(Standing::default()), Arc::new(Gate::default()));
            let voice = VoiceSender::new(
                outgoing,
                std::thread::current(),
                gate.clone(),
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
                gate,
                network,
                due: Time::ZERO,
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

        /// She holds the key too. Also says when the end of a packet was recorded, up to 20 ms too late.
        fn holding() -> (Self, impl Fn(u64) -> Time) {
            let mut this = Self::speaking();
            this.give(Order::Press(this.fake.now()));
            this.run(ms(200));
            // Its last sample was recorded a moment ago, and the numbers go on with the time.
            let (newest, ..) = *this.take().last().expect("the key opens the microphone");
            let now = this.fake.now();
            (this, move |number| now + ms(10) * (number - newest) as u32)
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

        /// One step of time. The thread only `runs` when the real one would wake up.
        fn step(&mut self, runs: bool) {
            self.driver.step(self.fake.now());
            self.fake.advance(self.fake.now() + STEP);
            if runs && (self.sending.is_awake() || self.fake.now() >= self.due) {
                self.round();
                self.due = self.fake.now() + self.sending.mouth.pause();
            }
        }

        /// What the user sees.
        fn is_sending(&self) -> bool {
            self.sending.mouth.exit.board.meter().sending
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

    /// The gate is closed 100 ms before the thread of the microphone hears of the mute. So nothing of what it makes in
    /// that time leaves. She speaks again a second later. Returns what left in all, and the gain after the mute.
    fn what_leaves(loud: f32, volume: bool, lies: bool) -> (Vec<Vec<u8>>, f32) {
        let mut anna = ByHand::new(Transmit::Continuous, false);
        anna.gate.lies.store(lies, Relaxed);
        anna.sending.mouth.capture.set_automatic_volume(volume);
        anna.standing.set_open(true);
        // Words, and in the time that never leaves something else.
        anna.fake.set_room(&anna.device, move |time| {
            let word = (time * 9.0).sin().max(0.0) as f32;
            let loud = if (3.0..3.1).contains(&time) {
                loud
            } else {
                0.1
            };
            loud * word * voice(time)
        });
        let mut left = Vec::new();
        let mut run = |anna: &mut ByHand, until: u64, is_closed: bool| {
            while anna.fake.now() < ms(until) {
                anna.driver.step(anna.fake.now());
                anna.fake.advance(anna.fake.now() + STEP);
                anna.sending.round();
                if is_closed {
                    anna.gate.start_period();
                }
                while let Ok(packet) = anna.network.pop() {
                    if anna.gate.pass(packet.ticket).is_some() {
                        anna.gate.has_left(packet.ticket);
                        left.push(packet.opus().to_vec());
                    }
                }
            }
        };
        run(&mut anna, 3000, false);
        run(&mut anna, 3100, true);
        anna.give(Order::Silence);
        anna.sending.round();
        // The end of the utterance stays here too.
        while anna.network.pop().is_ok() {}
        let gain = anna.sending.mouth.capture.gain();
        run(&mut anna, 4000, false);
        anna.give(Order::Speak(anna.fake.now(), anna.gate.permission()));
        run(&mut anna, 6000, false);
        // The clock begins at 1 s, so she was heard for 2 s before it and for 2 s after it.
        assert!((390..400).contains(&left.len()), "{}", left.len());
        (left, gain)
    }

    #[test]
    fn what_never_left_does_not_change_the_volume() {
        let all = |volume, lies| [0.1, 1.0].map(|loud| what_leaves(loud, volume, lies));
        let [one, two] = all(true, false);
        assert!(one == two, "gain {} and {}", one.1, two.1);
        // What had left still counts.
        assert!(one.1 > 5.0, "{}", one.1);
        // A gate that says that all of it left has to be found, but only the volume listens to it.
        let [one, two] = all(true, true);
        assert!(one != two, "gain {} and {}", one.1, two.1);
        let [one, two] = all(false, true);
        assert!(one == two && one == what_leaves(0.1, false, false));
    }

    /// The thread did not take an order, so the user is muted, but the thread hears nothing of that. 205 ms later the
    /// user speaks again, before the network thread looked at either of the two. Returns what left in all, and the
    /// gain at the end.
    ///
    /// Two faults: the thread never hears of the mute, or its packets name no permission.
    fn what_leaves_after_a_missed_mute(
        loud: f32,
        volume: bool,
        [never_hears, forgets]: [bool; 2],
    ) -> (Vec<Vec<u8>>, f32) {
        let mut anna = ByHand::new(Transmit::Continuous, false);
        anna.sending.mouth.capture.set_automatic_volume(volume);
        anna.sending.voice().by_hand.names_no_permission = forgets;
        anna.standing.set_open(true);
        // Words, and something else while muted. Both moments are in the middle of a word.
        anna.fake.set_room(&anna.device, move |time| {
            let word = (time * 9.0).sin().max(0.0) as f32;
            let loud = if (3.5..3.705).contains(&time) {
                loud
            } else {
                0.1
            };
            loud * word * voice(time)
        });
        let mut left = Vec::new();
        let mut run = |anna: &mut ByHand, until: u64, network_runs: bool| {
            while anna.fake.now() < ms(until) {
                anna.driver.step(anna.fake.now());
                anna.fake.advance(anna.fake.now() + STEP);
                anna.sending.round();
                if !network_runs {
                    continue;
                }
                while let Ok(packet) = anna.network.pop() {
                    if anna.gate.pass(packet.ticket).is_some() {
                        anna.gate.has_left(packet.ticket);
                        left.push(packet.opus().to_vec());
                    }
                }
            }
        };
        run(&mut anna, 3500, true);
        // As the call does, both times.
        anna.gate.new_permission();
        anna.gate.start_period();
        run(&mut anna, 3705, false);
        let now = anna.fake.now();
        if !never_hears {
            anna.give(Order::Silence);
        }
        let refused = Order::Transmit(Transmit::Continuous, VoiceConfig::default(), ms(3500));
        anna.give(refused);
        anna.gate.new_permission();
        anna.gate.start_period();
        anna.give(Order::Speak(now, anna.gate.permission()));
        run(&mut anna, 6000, true);
        (left, anna.sending.mouth.capture.gain())
    }

    #[test]
    fn what_was_said_during_a_missed_mute_changes_nothing() {
        let both = |volume, faults| {
            [0.1, 1.0].map(|loud| what_leaves_after_a_missed_mute(loud, volume, faults))
        };
        for volume in [false, true] {
            let [one, two] = both(volume, [false, false]);
            assert!(one == two, "volume {volume}, gain {} and {}", one.1, two.1);
            // For 2.5 s before it and for 2.3 s after it.
            assert!((470..480).contains(&one.0.len()), "{}", one.0.len());
            // The old utterance goes on, or its end leaves.
            for faults in [[true, false], [false, true]] {
                let [one, two] = both(volume, faults);
                assert!(one.0 != two.0, "volume {volume}, {faults:?}");
            }
        }
    }

    /// An utterance ends in the middle of a packet, and the rest of that was not recorded yet.
    #[test]
    fn no_time_is_below_zero_with_a_good_device() {
        let mut anna = ByHand::online(Transmit::Continuous);
        for _ in 0..20 {
            anna.give(Order::Silence);
            anna.round();
            anna.give(Order::Speak(anna.fake.now(), anna.gate.permission()));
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
        anna.give(Order::Speak(anna.fake.now(), anna.gate.permission()));
        anna.run(ms(50));
        assert!(!anna.take().is_empty());
    }

    #[test]
    fn who_starts_muted_is_silent() {
        let mut anna = ByHand::new(Transmit::Continuous, true);
        anna.standing.set_open(true);
        anna.run(ms(300));
        assert_eq!(anna.take(), []);
        anna.give(Order::Speak(anna.fake.now(), anna.gate.permission()));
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
        let voice = VoiceConfig::default();
        anna.give(Order::Transmit(
            Transmit::Continuous,
            voice,
            anna.fake.now(),
        ));
        anna.run(ms(100));
        assert!(!anna.take().is_empty());
    }

    /// It waits for 2 s and then breaks off what is sent. While she is muted there is nothing to break off, and
    /// nothing to begin.
    #[test]
    fn noise_suppression_opens_nothing_while_she_is_muted() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.run(ms(100));
        anna.take();
        anna.give(Order::Suppress(true));
        anna.run(ms(1900));
        let ends = |anna: &mut ByHand| anna.take().iter().filter(|(_, last, _)| *last).count();
        assert_eq!(ends(&mut anna), 0);
        anna.run(ms(300));
        assert_eq!(ends(&mut anna), 1);

        anna.give(Order::Suppress(false));
        anna.run(ms(1000));
        anna.take();
        anna.give(Order::Silence);
        anna.run(ms(100));
        anna.take();
        anna.give(Order::Suppress(true));
        anna.run(ms(2500));
        assert_eq!(anna.take(), []);
        anna.give(Order::Speak(anna.fake.now(), anna.gate.permission()));
        anna.run(ms(100));
        assert!(!anna.take().is_empty());
    }

    /// She speaks with the key up or muted, and from the middle of a word on her voice may open the
    /// microphone. That brings nothing from before along, also if less is enough from that moment on.
    #[test]
    fn a_voice_brings_nothing_from_before_it_could_open_the_microphone() {
        let above_noise = |above_noise| VoiceConfig {
            above_noise,
            ..VoiceConfig::default()
        };
        for by_unmute in [false, true] {
            for later in 0..20 {
                let mut anna = ByHand::speaking();
                let by_voice = |value, now| {
                    Order::Transmit(Transmit::VoiceActivation, above_noise(value), now)
                };
                if by_unmute {
                    anna.give(Order::Silence);
                    anna.give(by_voice(7.0, anna.fake.now()));
                }
                anna.run(ms(later));
                assert_eq!(anna.take(), []);
                let now = anna.fake.now();
                if by_unmute {
                    anna.give(Order::Voice(above_noise(0.0)));
                    anna.give(Order::Speak(now, anna.gate.permission()));
                } else {
                    anna.give(by_voice(0.0, now));
                }
                anna.run(ms(200));
                let sent = anna.take();
                let (first, newest) = (sent[0].0, sent.last().unwrap().0);
                // A packet for every 10 ms since then, and one that began before that with silence.
                assert!(
                    newest - first < 21,
                    "{by_unmute} {later}: {first} to {newest}"
                );
            }
        }
    }

    /// What happened around a release, while somebody spoke all the time.
    #[derive(Debug)]
    struct Rest {
        /// The user was shown as silent before the card worked again.
        silent: bool,
        /// How often there was more after the user was shown as silent and the key was up.
        again: usize,
        /// When the last of it was recorded, in ms after the release. Up to 20 ms too much.
        until: i64,
    }

    /// The sound card hangs for this long, or the `whole` computer and with it the thread that sends. The
    /// key goes up this long after that began.
    fn release_during_a_hang(whole: bool, hang: u64, before: u64) -> Rest {
        let (mut anna, recorded) = ByHand::holding();
        anna.fake.delay(&anna.device, ms(hang));
        let mut rest = Rest {
            silent: false,
            again: 0,
            until: i64::MIN,
        };
        let (mut released, mut ended, mut works) = (None, true, hang == 0);
        for time in 0..hang.max(before) + 350 {
            if time == before {
                released = Some(anna.fake.now());
                anna.give(Order::Release(anna.fake.now()));
            }
            let was_silent = !anna.is_sending();
            rest.silent |= was_silent && !works;
            let newest = anna.sending.mouth.newest;
            anna.step(!whole || time > hang);
            works |= anna.sending.mouth.newest.saturating_sub(newest) > ms(20);
            for (number, last, _) in anna.take() {
                ended = last;
                if let Some(released) = released {
                    rest.again += usize::from(was_silent);
                    rest.until = recorded(number).as_millis() as i64 - released.as_millis() as i64;
                }
            }
        }
        assert!(ended && !anna.is_sending(), "{hang}, {before}: {rest:?}");
        rest
    }

    /// Whoever let go and is shown as silent stays silent, also when the sound of that moment comes later.
    /// The same after more than 100 ms of lost sound. Otherwise the last word goes on.
    #[test]
    fn a_card_that_hangs_at_the_release_does_not_open_the_microphone_again() {
        let tail = KeyConfig::default().tail.as_millis() as i64;
        for whole in [false, true] {
            for hang in [0, 40, 65, 80, 100, 120, 136, 200, 600] {
                for before in (0..=hang.min(200) + 20).step_by(10) {
                    let rest = release_during_a_hang(whole, hang, before);
                    let case =
                        format!("whole {whole}, {hang} ms, key up after {before} ms: {rest:?}");
                    // If the card worked again before the release, the sound of that moment may leave.
                    assert!(rest.again == 0 || rest.until <= 20, "{case}");
                    // The thread looks every 30 ms whether 60 ms are over.
                    assert!(rest.silent || whole || hang < 100, "{case}");
                    // The card keeps the last 22 ms.
                    let broke = rest.silent || hang >= 120;
                    if before <= hang && broke {
                        assert!(rest.until <= 40, "{case}");
                    } else if before <= hang {
                        // The 200 ms count from the last sound that was here at the release.
                        assert!(rest.until >= tail - before as i64 - 20, "{case}");
                    } else if before >= hang + 20 && hang <= 80 {
                        assert!(rest.until >= tail - 10, "{case}");
                    }
                    assert!(rest.until <= tail + 20, "{case}");
                }
            }
        }
    }

    /// Somebody speaks with the key up, and presses it for a moment while the card hangs. He is shown as
    /// silent all the time. If the thread stands still too, it is only late, and that is no break.
    #[test]
    fn a_short_press_while_the_card_hangs_has_no_last_word() {
        for hang in [65, 80, 100, 136] {
            for press in (0..hang - 10).step_by(10) {
                for release in [press + 1, press + 10, press + 40] {
                    let (mut anna, recorded) = ByHand::holding();
                    anna.give(Order::Release(anna.fake.now()));
                    anna.run(ms(400));
                    anna.take();
                    assert!(anna.sending.mouth.capture.meter().speech && !anna.is_sending());
                    anna.fake.delay(&anna.device, ms(hang));
                    let mut released = Time::MAX;
                    for time in 0..hang.max(release) + 350 {
                        let now = anna.fake.now();
                        if time == press {
                            anna.give(Order::Press(now));
                        }
                        if time == release {
                            anna.give(Order::Release(now));
                            released = now;
                        }
                        anna.step(true);
                        for (number, ..) in anna.take() {
                            // If the card worked again before that, it is a press as any other.
                            let is_late = recorded(number) > released.saturating_add(ms(20));
                            assert!(
                                !is_late || release > hang,
                                "{hang} ms, from {press} to {release}"
                            );
                        }
                    }
                }
            }
        }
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
            let voice = VoiceConfig::default();
            anna.give(Order::Transmit(transmit, voice, wrong(&anna)));
        }
        anna.run(ms(300));
        anna.take();
        anna.give(Order::Silence);
        anna.give(Order::Speak(wrong(&anna), anna.gate.permission()));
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
        let speak = &mut |anna: &mut ByHand| {
            anna.give(Order::Speak(anna.fake.now(), anna.gate.permission()))
        };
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

    /// Copies that were sent, and whether every packet was as small as without.
    fn copies_of(anna: &mut ByHand) -> u64 {
        let copies = |anna: &ByHand| anna.sending.mouth.capture.counters().copies;
        let before = copies(anna);
        anna.take();
        anna.run(ms(200));
        let sent = anna.take();
        assert!(sent.len() > 5 && sent.iter().all(|(_, _, size)| *size <= 90));
        copies(anna) - before
    }

    #[test]
    fn copies_are_only_sent_if_the_user_and_the_server_want_them() {
        for (choice, usual, with_loss) in [
            (SendCopies::Never, false, false),
            (SendCopies::AgainstLoss, false, true),
            (SendCopies::Always, true, true),
        ] {
            let mut anna = ByHand::new(Transmit::Continuous, false);
            anna.sending = anna.sending.with_copies(choice);
            anna.standing.set_open(true);
            anna.standing.set_over_udp(true);
            anna.run(ms(200));
            for (much_is_lost, wanted) in [(false, usual), (true, with_loss), (false, usual)] {
                anna.standing.set_copies(much_is_lost);
                let case = format!("{choice:?}, {much_is_lost}");
                assert_eq!(copies_of(&mut anna) > 5, wanted, "{case}");
                let format = anna.sending.mouth.exit.board.format();
                assert_eq!(format.copies, wanted, "{case}");
                assert_eq!(copies_of(&mut anna) > 0, wanted, "{case}");
            }
        }
    }

    #[test]
    fn no_copies_with_a_format_that_was_not_measured() {
        let mut anna = ByHand::new(Transmit::Continuous, false);
        anna.sending = anna.sending.with_copies(SendCopies::Always);
        anna.standing.set_open(true);
        anna.standing.set_over_udp(true);
        anna.run(ms(200));
        let usual = Format::default();
        let other = |bitrate, frames_per_packet| Format {
            bitrate,
            frames_per_packet,
            ..usual
        };
        for format in [other(40_000, 1), other(71_000, 1), other(36_000, 2)] {
            anna.give(Order::Format(format));
            copies_of(&mut anna);
            assert_eq!(copies_of(&mut anna), 0, "{format:?}");
            anna.give(Order::Format(usual));
            assert!(copies_of(&mut anna) > 5);
        }
        // The server lowers its limit in the middle of the call.
        anna.standing.set_limit(64_000);
        copies_of(&mut anna);
        assert_eq!(copies_of(&mut anna), 0);
        anna.standing.set_limit(558_000);
        assert!(copies_of(&mut anna) > 5);
        // UDP does not work for a while, so voice goes over TCP.
        anna.standing.set_over_udp(false);
        copies_of(&mut anna);
        assert_eq!(anna.sending.mouth.exit.board.format(), usual);
        assert_eq!(copies_of(&mut anna), 0);
        anna.standing.set_over_udp(true);
        assert!(copies_of(&mut anna) > 5);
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
            copies: false,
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
