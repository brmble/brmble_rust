# The first window

Plan for milestones 4b and 8, corrected after its review. Date: 2026-12-27.

Marks: **[measured]** run on this PC, **[read]** read in source code, **[inferred]** reasoning. "Probe" is a throwaway window with GPUI 0.3.0 in the Letterbox layout, without sound or network. "Voice branch" is `feat/m4-voice` at `cff7e8b`, which is not merged; its API can still change. `brmble-client` has no README, so its API comes from the source.

## What GPUI 0.3.0 costs

Ryzen 7 9850X3D, 8 of the 16 logical processors, crates already downloaded. [measured]

| Build | From nothing | Only our crate again | Program |
|---|---|---|---|
| Release, GPUI only | 252 s | 8 s | 14.0 MB |
| Release, with `brmble-client` of the voice branch (Opus, TLS, devices) | 274 s | not run | 20.7 MB |
| Debug, with the test driver | about 168 s | 7-16 s | 45.7 MB |

- The release window opens 0.29 s after the start and uses 57 MB. At rest it takes 5 ms of processor time per second; with 50 changes per second 57 ms. [measured] So we draw only when something visible changed.
- **Licences:** the 326 packages for Windows (385 with the driver) pass `deny.toml`, advisories included. [measured with cargo-deny 0.22.3] CI would fail for two other reasons, both fixed by a change of its settings (question 1):
  - It looks at all platforms, and four packages that Windows never uses do not fit: `dwrote`, `option-ext` and `cbindgen` (MPL-2.0) and `libfuzzer-sys` (NCSA). [measured]
  - `gpui-driver` comes from git, and `unknown-git` is `deny`. [measured]

## 1. Structure

New crate `crates/brmble-app`, with exactly GPUI 0.3.0: it changes often before 1.0. GPUI is a dependency for Windows only. On Linux, CI then builds the model and the worker without system libraries for graphics. The Android job names its crates one by one, so it never sees this one. [read]

| Part | Contents | GPUI |
|---|---|---|
| `model` | All that the window shows. No clock, no threads, no I/O | No |
| `worker` | Thread `brmble-app`. Owns the `Call`, puts its events into the model, and makes only calls with a fixed limit | No |
| `sound` | The devices to choose from (read on a thread of its own), why one does not work, how loud somebody is | No |
| `key` | What the talk key does, why the microphone closed, how a choice ended, and the words for all of that | No |
| `files` | A thread of its own for the secrets (`brmble_client::storage`), the old account and the settings: a JSON file with servers, name, devices, mode, key and the volume of others, without secrets. One running copy per folder, with a lock that Windows ends with the program. **Who we are on a server is only with the secrets.** The old account is one entry there, so it comes along as a whole or not at all | No |
| `view`, `main` | Pages and controls: reads the model, sends intents. Options and start | Yes |

```text
click, key ─► view ── Intent ──► worker ──► Call, Client, files
                                    │
screen ◄── view ◄── newest Model ◄──┴── Events, device events, and every 20 ms:
                                        is_muted, is_deafened, talking, meter
```

- **The UI thread never calls the client.** `Call::set_muted` can wait 20 ms for the audio thread, `is_muted` waits for the same lock, dropping a `Call` joins threads, and `Backend::devices` can take seconds. [read] The view only has a sender of intents and a receiver of models.
- **The worker waits for an intent for at most 20 ms**, then reads all events and the four values. A click therefore reaches the engine at once. Of each kind only the last intent waits, so a worker that comes back finds "muted" and not the clicks before it. Without a call it sleeps. Listing devices and dropping an old call happen on short-lived threads, so they never delay a mute.
- **The worker never touches a file.** `storage` tries for 5 s if another program holds a file [read], and a mute or a released key would wait behind that.
- **The view keeps the time.** A worker that hangs cannot say so. In every round it leaves the model together with the time at which it asked the engine, and the number of the last intent that it handled. The view looks ten times a second during a call, and in every frame, and judges the age of the model that it shows.
- **Only the newest model counts.** The worker compares and copies first, then swaps one pointer and wakes one GPUI task. Neither side waits for the other: what does not get through now comes 100 ms later. A login with thousands of events gives a few redraws. The client stops reading from the server after 12,000 unread events [read]; a slow window cannot cause that, because the worker reads them.
- **The mode of the talk key belongs to the engine.** `Call` sets the session to voice activity and decides per sample. [read] The window uses `Call::set_transmit`, never `Client::set_transmit_mode`.
- **`driver` feature:** off by default. With `driver` the crate does not compile as a release, nor without debug assertions. A driver build uses the imagined computer of `brmble-device` and refuses any server that is not on this PC. It also has an imagined keyboard (`keyboard`), which takes its keys from the standard input, and never opens the real one. Every build for development needs `--data DIR`, so no test ever touches the data of a user.

### Muted and sending

The voice bar says what the engine says. A click only sends an intent; the button then says "Muting" until the engine confirms. `Call::set_muted` closes within about 20 ms [read], so a confirmation that stays away means that the worker hangs.

| Bar | Shown when | Colour |
|---|---|---|
| Sending | `meter().sending`, and `is_muted()` is false. The meter is what the thread that sends said last. If that hangs it is old, while a mute is already complete: the client closes the gate in front of the sockets itself. So the mute goes first | Cobalt |
| Ready: speak to send / Hold KEY to talk / Hold the button to talk | Not muted, not sending. The key only if somebody really listens to it | Dark |
| KEY is not ready yet | Nobody listens to the key yet, such as just after an unmute. A press in that time does not count, so the bar may not promise it. After 300 ms it says "Hold the button to talk" | Dark |
| KEY is down, but nothing is sent | The key is held for 300 ms already. Shorter is normal while the microphone opens | Dark |
| Let go of KEY first | The key was down from the start, or Brmble ended the hold | Dark |
| You are muted / You are deafened | `is_muted()` / `is_deafened()`, after our call returned | Dark, button light red |
| Nobody hears you, with the reason: muted by an administrator, not allowed here, not connected, not back in the channel | `is_muted()` and the last `VoiceBlocked` | Dark |
| No microphone | Capture stopped and nothing is sent, see the notices | Dark |
| **State unknown. Others may hear you** | During a call: no sign of life for 500 ms, or an intent that was not handled for 500 ms. Goes before every other row | Red |

**When Brmble closes the microphone while the key is held**, the reason gets a line of its own under the state, and the channel is not shown: for 10 s, and as long as the key is still down. It is gone when the user speaks again, mutes, or when the state is unknown.

Our own row in the channel list shows what the **server** says, because that is what others see. The two can differ for a moment. While the state is unknown, all people get "State unknown".

### The devices

- **The microphone opens at each attempt to connect**, before the server answers, so that the first word is not lost. The page says so with the name of the microphone. On a page with a question about the certificate it is closed again.
- **A Bluetooth headset asks first.** `Call` refuses its microphone until the user agrees, whatever made it the device. The microphone in use goes on until the answer: `Call` does that if the default moved, and the worker asks before the switch if the user chose the headset. The answer is remembered per headset. A device with an unknown connection opens, and the voice bar and the settings show its name.
- The list is read again every 2 s while somebody looks at it, and when a device of the call changes.
- A gap of less than 0.5 s gives no message, only the state in the voice bar.

### Choosing the talk key

- **The worker chooses, with `talk_key::Choosing`**, and not the window with its key events. So the key that is chosen and the key that is heard later have the same scan code. The call has no key meanwhile.
- **The window swallows its own keys meanwhile**, or Space would press a button and Tab would go on. A key that went to the choice does nothing in the window until it goes up, also after the choice. Only its own "up" and its own repeats count for that. If the "up" is lost, the key works again after 2 s. If the worker stands still, only a key that went to the choice stays away from the page. An "up" is never swallowed, and Alt+F4 always closes the window. The worker can be faster than the message with the key. So if the window saw no press in the last 500 ms, the next new key is that one and does nothing either.
- **Known, and left as it is:** if somebody presses two keys within 500 ms and the first came before the reader was ready, the second is the talk key and can also do its normal work on the page, for example move the focus. The same if the worker tells the page about the chosen key before the page saw that key, and then stands still for more than 500 ms.
- Esc, 10 s, another program and a keyboard that does not work end it, each with its own text. A second click, another part of the page, "Remove" and "Done" end it without one.
- **The end counts at once**, as it does for the talk button: the window says it in a number that the worker reads after it has the key. So a key that is pressed after "Done" is no talk key, also if the worker stood still and the message about "Done" still waits. Each choice has its own number, so an old end does not stop a new choice. Going to another program counts at once in the same way, also if the user is back before the worker saw it. The thread that listens looks at that number too, every 50 ms and with each key, so nobody listens any more after that, whatever the worker does.
- **A key goes to the choice or to the page, never to both.** If the worker stands still, the page gets the keys again, but the thread that listens for the choice has them too. So the window ends the choice before it lets a key through. Both sides do that in one atomic step, and whoever is first has the key.
- **There is no default key.** Nobody listens, and no thread for it exists, before the user has chosen one. "Remove" takes it away again.
- The settings keep the scan code, as `key:0042`. A stored key that is none, such as "Mouse 4", becomes no key, with one message.
- The page says what happens with the keys of the user (`05-talk-key.md`, section 3.1, word for word), what else the chosen key does, and that it does not work while a program with administrator rights is in front.
- A key that does not work for 1.5 s, or a keyboard that goes on although nobody listens, is a message with "Try again". So is a key that stays blocked for some 6 s because the keyboard cannot be read, whether somebody held it or not (`TalkKeyStatus::is_unreadable`): to let go does not help then. **Known, and left as it is:** if the key goes up for so short a time that the worker does not see it, the 6 s go on from before, so the message can come too early.
- **The program listens to the real keyboard** since the reader passed the real test (`05-talk-key.md`, section 8.3), and only after the user chose a key. `main.rs` is the only place that asks for it, and not in a build with `driver`. `clippy.toml` of the crate forbids it everywhere else, and a test looks after the exception. Without a keyboard the page does not speak of a key, and a stored one stays as it is.

### How loud somebody is

Volume (0 to 200 %) and mute per person are only for us. They are remembered **by the hash of the certificate** that the server tells, never by name: somebody else can have that name tomorrow. Without a hash they last until the connection ends. The window shows what the engine uses, not what was asked.

### Needed from the client

1. A store for secrets without `cfg(windows)` in the caller, for example `storage::open(folder)`.
2. **A talk key that works while a game has the focus.** It is there now: `brmble_client::talk_key`. GPUI only sees keys in its own window and has no global keys on Windows. [read] The repository rules allow such code only in a marked part of `brmble-client`.

## 2. Mockup against GPUI

| Mockup | GPUI 0.3.0 | Choice |
|---|---|---|
| Font as WOFF2 | Refused: "error in an input file". The same font as TTF works, bold included; Cyrillic, Arabic and emoji come from Windows [measured] | Convert to TTF, 78 kB. The licence reserves no font name [read]. For Console it would: IBM reserves "Plex" |
| `oklch()` colours | RGB and HSL only [read] | One table of converted colours. The focus colour lies just outside sRGB and is clipped |
| Focus ring with a gap, orange | No `outline` [read]. Two shadows without blur look the same, only with keyboard use [measured] | Two shadows. On the voice bar in white: orange has a contrast of 2.0 with cobalt and 1.8 with red, and 3 is the least (calculated) |
| Own title bar | Works: areas for drag, minimise, maximise and close [read]. Keyboard: Alt+F4 and Alt+Space, as in every window [inferred] | As in the mockup |
| Icons and logo from one SVG sheet | One file per picture, one colour each. The logo looks right [measured] | Separate files. The icons are "Feather / Lucide-style" according to the old client [read]; compare them and add a notice |
| Width and height rules | No media queries, but the size is known while drawing [read] | 288 or 236 px side, as in the mockup. Smallest window 960x600 |
| Thin scrollbar | Scrolls, but draws no bar [read] | A small bar of our own that only shows the position |
| Text fields, lists, menus | None. The GPUI examples have a text field (Apache-2.0) [read] | Port that field with a notice. Devices are a list on the page, not a menu |
| Tabs, search, messages, direct messages, Share | Possible, but the client has no chat or screens yet | **Leave them out**, no dead buttons. The column shows the people in your channel, each with their state in words |

**Animation:** none in the first version. GPUI does not read the Windows setting for less motion [read], and it would only cost time during a game. Speaking is an icon, bold text and a colour.

**Screen readers.** GPUI gives Windows roles, names, states and ids. In the probe UI Automation could press Mute, and saw "Muted" only after the confirmation. [measured]
- Text without a role is invisible to a screen reader [measured], so every text that matters gets one.
- There is no call for announcements, "disabled" or "modal" [read]. We can set them on the AccessKit node below: that compiles and runs, but neither Narrator nor NVDA was tried. A text field does not report cursor and selection unless we add them [read]. First version: its value only.

## 3. Screens, states and ids

One helper sets the id for GPUI, the driver and Windows together with role and name, so none can be forgotten. A test takes from the example what has to be there, and fails on anything that is missing, unexpected or without a name. Tab moves between controls; the channel list is one stop with arrow keys, Enter joins and Left and Right fold. A double click joins, as in the old client. [read]

| Screen | Shown when | Ids |
|---|---|---|
| Frame | Always | `window-minimize`, `window-maximize`, `window-close`, `open-settings` |
| Old account | There is one, we have no certificate yet, and nobody answered. Comes back with the reason if it did not work. **Which account:** several came along, and nobody said which one this server knows. Until then nobody is contacted | `old-account-problem`, `old-account-text`, `old-account-otherwise`, `old-account-take`, `old-account-new`; `account-ID`, `account-cancel` |
| Connect | No connection wanted, or the first attempt failed: then with the reason above the fields, which stay filled in, and the client does not go on unseen | `connect-problem`, `connect-address`, `connect-name`, `connect-password`, `connect-go`, `connect-recent-NAME@SERVER` |
| Start, Connecting | Another copy uses the folder, or it cannot be used. Until the settings are read: a change would erase them. `Event::Connecting` | `refused-reason`, `refused-close`; `starting-state`; `connecting-state`, `connecting-microphone`, `connecting-cancel` |
| Main | Online | `server`, `channels`, `channel-ID`, `channel-ID-fold`, `user-SESSION`, `people`, `person-SESSION`, `person-SESSION-sound`; for one person at a time `person-SESSION-level` with `-mute`, `-quieter`, `-volume` and `-louder` |
| Voice bar | A call exists | `voice-state`, `voice-closed`, `voice-talk`, `voice-mute`, `voice-deafen`, `voice-leave` |
| Certificate changed | `CertificateChanged`. Full page, old and new fingerprint, focus on refuse | `certificate-old`, `certificate-new`, `certificate-refuse`, `certificate-trust` |
| Refused or removed | `Rejected`, `Kicked`, `LoggedInElsewhere` or another end without `retry_at`, after we were online | `ended-reason`, `ended-retry`, `ended-change` |
| Settings | Opened. Replaces the reading column; the voice bar stays | `settings-close`, `settings-microphone-ID`, `settings-loudspeaker-ID` with the id of the device, `settings-level`, `settings-mode-voice`, `settings-mode-key`; without a key `settings-noise-low`, `-normal`, `-high` and `-now`; `settings-talk-key` with `settings-key`, `settings-key-remove`, `-result`, `-remark`, `-limit` and `-privacy` |

Notices are a row above the people. Each has the id `notice-KIND`. Its buttons are `notice-KIND-act` and, if there is a second one, `notice-KIND-other`. A long one takes four lines and scrolls: `notice-KIND-text`. Without a sign of life the ones about this moment are gone, because "nobody hears you" may be wrong then. `first-visit` says that there is no earlier certificate of this server to compare with; we do not stop for that (`PLAN.md`).

| Kind | Shown when | Text and action |
|---|---|---|
| `reconnecting` | `Offline` with `retry_at` | "Connection lost. Trying again in 4 s" - Try now. The people go grey. The reason decides the text: a full server also has a `retry_at` [read] and says "The server is full" |
| `tunnel` | `Route::Tunnel` for 10 s. Every connection starts that way [read] | "Voice takes the slower way (TCP)" |
| `microphone` | Capture stopped | One text each for none, the chosen one is not connected, in use by another program, not allowed by Windows, other - Choose another |
| `silent-microphone` | `Microphone::Dead` | "Your microphone gives only silence. Is it switched off?" |
| `bluetooth` | The microphone would be a Bluetooth headset | "This makes all sound of the headset worse" - Use it, Choose another |
| `loudspeaker` | Playback stopped | "You hear nothing: ..." - Choose another |
| `talk-key` | The key does not work for 1.5 s, or the keyboard goes on although nobody listens | "Your talk key does not work: ..." or what to do if it goes on - Try again |
| `key-forgotten` | The settings had a key that is none, once | "You have no talk key any more" - Choose a key |
| `channel` | `JoinFailed`, `PermissionDenied` | The reason. Nothing moved |
| `storage` | Saving or reading secrets failed | What was not saved. Never a new identity without asking. If older settings are lost, the way to talk is lost with them, so every start is muted until the user unmutes once |

Names and reasons come from the network. The model removes control characters and characters that change the writing direction, and cuts after 4,000 characters; the view cuts long names. A list has no positions as identity: a click that started on one device, server, message or certificate does nothing if another one came in its place. A typed password is gone when its page or its address is.

## 4. Steps, one PR each

| # | Contents | Tests |
|---|---|---|
| 1a | **Window without a client.** Crate, model, frame, main screen and voice bar from fixed examples, fonts, icons, `driver` feature, changes in CI and `deny.toml` | Every row of the voice bar. GPUI's own tests, without a window: every control has id and name, keyboard order, a click on Mute changes no state, a worker that hangs gives "unknown". Driver: pictures at 1280x800 and 960x600. The driver also runs on GitHub, without a graphics card: 16 pictures in 21 s. The large window is only 1024x720 there [measured] |
| 1b | **The other screens**, text field and notices, still from examples | The same for each screen and notice |
| 2 | **Connect.** Worker, files, settings, **the old account before a new identity is saved** (names on a server belong to its certificate; `old_client` is in `main`), pinned certificate, channels and users, join, all states of the connection. On `Client` from `main`, so it need not wait for the voice branch | Our fake server on this PC: wrong password, kick, other certificate, no UDP, server gone and back, 1,000 users. Nothing is sent after another certificate. Secrets are unreadable in the data folder. Import from made-up folders only. A file that is held for 5 s delays no intent |
| 3 | **Voice.** `Client` becomes `Call`: speaking, mute, deafen, both modes, talk button, devices, volume per person. This is milestone 4b, without a key | Imagined devices, fake server: after "You are muted" no voice packet arrives, and none after the window is closed. Unplug, refuse and change devices during a call. A headset never opens without a yes. A volume does not go to somebody else with the same name or session |
| 4 | **Talk key everywhere.** Part of `brmble-client` with Raw Input, a stub for other systems, choosing the key in the settings. See "A key that hangs" | Imagined keyboard: every row of that list, and change of key while held. By hand once: a game in front |
| 5 | **First real use.** Program icon, notices of all licences, instructions for the team | Before a release also muting with the audio harness, as milestone 8 says |

**A key that hangs.** The engine knows no longest hold, so a "key up" that never arrives would leave the microphone open. The talk button already asks Windows ten times a second for the real state (`brmble_client::input`), because any mouse button that goes up can take the message about the main one away. [read] GPUI also sends "key up" to whatever has the keyboard at that moment, so the button goes up as well when it or the window loses the keyboard, when the window is minimized or hidden, when the mouse goes up anywhere, and when the button itself is gone. `view/tests/talk.rs` goes through these with the real worker and imagined devices. A window that stops working ends the hold too: ten times a second it tells the worker that the button is still held, and after 750 ms without that the worker lets go. Only a new press counts then. The limit is not shorter, because a press on the title bar can hold a window for about half a second [from memory, not measured]; while a window is moved or gets another size, GPUI goes on with a timer of 10 ms [read]. A hold that Windows never confirms, such as a finger on the screen, ends with anything that goes up and after 60 s at most. A window that is gone means silence for the worker, whatever it was asked before. Step 4 lets go when the session locks, a window with higher rights gets the focus, the keyboard goes away or the call is replaced, and it asks Windows for the real state of the key while it is held. It listens only with push-to-talk on and a key set, to the mouse only if a mouse button was chosen, and it keeps nothing of other keys.

## 5. Risks and questions

| Risk | Answer |
|---|---|
| The voice branch changes | Steps 1 and 2 do not need it. Only the worker touches `Call` |
| `gpui-driver` holds a key or a button in the program and not in Windows, so Windows never confirms such a hold [read] | The window test holds the talk button both ways. The unusual ways in which a hold ends are for GPUI's own tests |
| Raw Input may not see keys while a program with administrator rights is in front [inferred] | Test it in step 4 and say it in the settings. Voice activation always works |
| **Open, not explained:** once, in a run of all app tests on a PC at 100 %, a program with voice activation sent nothing for 20 s while an imagined voice spoke [measured]. The microphone was open, and the user was not muted | It did not come back: 64 runs of that test alone or under load, and 12 runs of all tests. How much sound was lost in that run is not known. A test that fails this way now writes down the sound, the losses, the level and how late the PC was |
| A microphone that loses more than half of its sound can stop voice activation, because the level of the noise does not come down between two words [measured in the engine, **synthetic voice**, regular losses] | Up to 50 % lost it sends after 0.55 s at most, with 60 to 68 % after 2 to 7 s, and with 75 % never in 20 s if the voice does not rest for longer than 200 ms. Not repaired, not urgent |
| The default microphone becomes a Bluetooth headset during a call and opens without a question | `Call` stops it, see "The devices" |

Decisions. The owner agreed to 1, 3, 4 and 5 on 27 December 2026.

1. **`deny.toml`** accepts git for `maui1911/gpui-driver` only, and checks only Windows, Linux and Android. The list of licences stays as it is, and the driver is fixed to one commit.
2. **What is in the large column until there is chat?** *Decided for now, can be changed: the people in your channel, and no buttons that do nothing.* "Leave" then means: disconnect from the server.
3. **The old account:** ask once at the first start, copy it, and leave the old files alone. As long as both programs use one account, the server throws out the one that was there first.
4. **System-wide talk key:** the program then sees every key, compares it with the chosen one and keeps nothing. With Raw Input, and with no key set by default. The old client uses a mouse hook [read], which can slow down the mouse for all programs [inferred].
5. **`gpui-driver`** has "key up" and "hold" on the branch `gpui-0.3`. The installed program stays as it is.
6. **Data folder:** *Decided for now, can be changed: `%LocalAppData%\Brmble Voice`.* `%AppData%\Brmble` holds the data of the old client, and `%LocalAppData%\Brmble` is where its installer puts the program [inferred from its package name].

## 6. Test releases

`.github/workflows/release.yml` builds a zip for Windows and makes a pre-release of it. Somebody starts it by hand on `main`, and only a commit with a green CI gets one.

- **An installer and a zip.** `Brmble-Setup.exe` is made with Inno Setup from the unpacked zip, by `crates/brmble-app/installer/Brmble-Setup.iss`. It puts the program in `%LocalAppData%\Programs\Brmble Voice`, for one user and without an administrator, so that the program can go on to update itself there. It closes a Brmble that runs only after the user agreed; only a silent installation, which somebody has to type (`/SILENT` or `/VERYSILENT`), closes it without a question. It keeps the data at removal unless the user says otherwise, and never touches the old Brmble. `installer/test.ps1` tries all that in the workflow. Updates only use the zip.
- **The program is one file.** The C runtime of Visual Studio is in the program, also for Opus and `ring`, and the workflow fails if the program needs a file that is not part of Windows. The program is not signed, so SmartScreen warns.
- **The last line of the settings (`settings-build`) says which build it is:** the version and the commit, from `BRMBLE_BUILD` at build time. Every other build says that it is not a release.
- **The icon is the logo**, in the colours that it has in the title bar. It has a light square behind it, because a dark logo is gone on a dark taskbar. `tests/icon.rs` makes the file from `logo.svg`, and checks that every size is still the logo and that the program has it. At 16 px only the outline of the berry is left. The second row has the same small icons, four times as large: [all sizes](04-app/icon.png).
- **Licences:** `cargo-about` collects the texts of all crates in the program, with the list of `deny.toml`. It leaves out most owners of the code in C, assembly and shaders, so `c_notices.py` takes those notices from the source files. The texts of `THIRD-PARTY-NOTICES.md` and of the standard library of Rust are next to it.
- **The program updates itself** with `brmble-update`. The job `sign` waits until somebody allows this version. Then it signs a small file with the version, the size and the hash of the zip, and `verify` lets the new program itself check that. Without this file no Brmble takes a release. Its first question goes out when its window shows something, unless the settings say no, and then one every 3 hours. A build of a developer or of a pull request asks nothing. The steps of a release are in [RELEASING.md](../../.github/release/RELEASING.md).
- **`.github/release/README.txt` is for the user**, in the zip and as the text of the release. It says what works and what does not, so it changes together with the program.
