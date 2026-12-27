# A talk key that works everywhere

Plan, no code yet. Date: 2026-12-27. It fills in step 4 of the plan for the window (`04-app.md`, on the branch `feat/m8-app-connect`).

Marks: **[read]** in source code or in the documentation of Microsoft, **[inferred]** reasoning, **[memory]** not checked again, **[proposal]** a number I chose. **Nothing in this document was measured**: no key was read on any PC for it.

Agreed with the owner: the key also works while another program has the focus, Brmble sees every key press through Raw Input, it keeps nothing, and there is no default key.

## Summary

- **Two witnesses to talk, one to stop.** Only a real "down" event of the chosen key opens the microphone. While it is open, Brmble asks Windows every 50 ms whether that key is still down. The first of the two that says "up" closes it.
- **No answer means closed.** The thread that reads the key has to say "still held" again and again. If it hangs, the audio thread closes the microphone by itself after 300 ms.
- **One case is left that no program can see:** a wireless keyboard that dies while the key is down. Only a longest hold ends that.
- **Other keys** get as far as one comparison in one buffer, which is then wiped. Brmble listens only while a call can use the key.
- **While a program with administrator rights is in front, the key does not work**, and a hold ends. Mumble solves this with a signed program and a special right; I advise against that for now.
- Six choices are open, in [section 9](#9-open-choices). The mouse is the one that goes further than what was agreed.

## 1. What others do

| | Old Brmble [read] | Mumble 1.5.939 [read] |
|---|---|---|
| Keyboard | Asks `GetAsyncKeyState` for the chosen key every 50 ms. It has code for Raw Input, but does not use it | Raw Input on its main window |
| Mouse | A hook (`WH_MOUSE_LL`) on the thread of the window | Raw Input |
| Listens | During the use of push-to-talk or a shortcut | From start to end of the program, to keyboards, mice and game controllers |
| Keeps | The chosen keys | A list of all keys that are down now |
| Ends a hold by itself | On connecting, disconnecting and changing channel | Never: I found no reaction to a locked session, sleep or a removed keyboard that lets a key go, and no longest hold |
| Program with administrator rights in front | Does not work [inferred] | Works if it is signed and installed in `Program Files`: `bEnableUIAccess` "allows Mumble to receive WM_INPUT messages when an application with elevated privileges is in foreground" |

What went wrong there, and what we take from it:

| Report | Cause | Here |
|---|---|---|
| Old Brmble #99: the talk key no longer works in other programs | `RegisterHotKey` takes the key away | Raw Input only listens |
| Old Brmble #538: talking all the time after connecting or joining | An old "down" survived the change | Every such change ends the hold, and the key must be pressed again |
| Old Brmble, commit `e39929b9`: `GetAsyncKeyState` said "down" for mouse buttons that were up | Not known | That answer alone never opens the microphone |
| [Mumble #5706](https://github.com/mumble-voip/mumble/issues/5706), [#5758](https://github.com/mumble-voip/mumble/issues/5758): stays open in 1-10% of the presses of a mouse button | One Raw Input event can hold several changes of buttons, and those were skipped ([#5739](https://github.com/mumble-voip/mumble/pull/5739)) | Look at each bit. "Down" and "up" of our button in one event counts as up |

[01-existing-brmble.md](01-existing-brmble.md) said that the old client uses Raw Input. That was wrong and is corrected with this document.

### Why not simply ask for one key every few milliseconds?

It has a real advantage, so here is the comparison. With polling Brmble would never receive any other key.

| | Raw Input, plus asking while held (this plan) | Only asking, every 5 ms |
|---|---|---|
| Other keys | Pass through one comparison | Never reach Brmble |
| A wrong "down" from Windows | Changes nothing | **Opens the microphone.** The old client has seen it, and after a locked session Windows can think that a key is still down [memory] |
| A lost "up" | Closed within 50 ms | Closed within 5 ms |
| Delay | One message | 2.5 ms on average, 5 ms at most: not audible, because of the 20 ms before the key [inferred] |
| Which key | The place on the keyboard | The meaning in the present layout; keys of the number block change with Num Lock and Shift |
| Work | Nothing while nobody types | 200 times per second during a call |

**Advice: stay with Raw Input**, because of the second row. If the owner prefers that Brmble never receives other keys, polling is the honest alternative, and all of section 5 except its first layer stays the same.

## 2. Where it lives

| Part | Place | Platform code |
|---|---|---|
| Rules: held or not, why it ended, choosing a key | `brmble-client`, `talk_key.rs`. No clock and no thread: events and time come in | No |
| Source of keys: a trait with "listen to this key", "is it down", "stop" | The same file | No |
| Reader for Windows: thread, window, Raw Input | `brmble-client`, `windows/keys.rs`, in the marked part | Yes |
| Other systems | A source that says "not possible here". The window then offers only the talk button | No |
| Press, release and the lease (section 5) | `call.rs` and `call/sending.rs` | No |
| Showing and choosing the key | `brmble-app` | No |

It is not in `brmble-device`: that crate is about sound, and the key belongs to the call. `brmble-engine` does not change.

**The call owns the reader.** `Call` gets `set_talk_key(Option<Key>)`. So the reader cannot outlive its call, a new call starts with nothing held, and `Call` itself knows when the key is useless: muted, deafened, not connected, or another mode. For this the clock, the wishes and the orders of `Call` move into a part that the key thread shares. Dropping the call stops and joins the key thread first, and then does what it does today.

**The thread** `brmble-key`:

- It makes a message-only window and runs its message loop. Such a window is invisible, cannot be found in a list of windows and gets no broadcasts [read], so everything that we need is registered by name.
- It registers with `RIDEV_INPUTSINK` (also without the focus) and `RIDEV_DEVNOTIFY` (a keyboard came or went) [read].
- It has a raised priority, but below the audio threads. It never opens a file, never writes a log and never waits for the window of the app.
- While the key is up it sleeps. While the key is down it wakes every 50 ms.
- **There can be one per process:** Windows keeps one window per kind of device, the last one that asked [read]. A second reader is refused with an error. GPUI 0.3.0 does not use Raw Input, hooks or `GetAsyncKeyState` [read], so there is no conflict.

**The moment of the key.** The thread itself calls `Call::press` and `release`, not the worker of the app, and these read the clock of the call as their first step [read]. So the moment is that of the arrival of the message. Windows also puts a time in the message, but that one moves in steps of 10-16 ms [memory], which is worse than the wait it would repair.

**Talk button and key at the same time.** The engine knows one key. Letting go of either one ends the hold. That can cut somebody off who does both, and never leaves a microphone open.

## 3. Privacy

### 3.1 For everybody who uses Brmble

**Why does a voice program see my keys at all?** You hold a key to talk while a game or another program is in front. Windows then gives keys to that program and not to Brmble. A program can ask Windows to get the keys as well. In the way that we use, called Raw Input, it then gets all keys and cannot ask for just one. So Brmble gets every key, compares it with your talk key, and throws it away if it is another one. There is a way to ask about one key only, again and again. Section 1 says why we do not use it: it can open your microphone while you press nothing.

**What if I do not want that?** Then nothing happens: Brmble comes without a talk key. As long as you choose none, it never asks Windows for keys. Voice activation and the talk button in the window work without it.

| Question | Answer |
|---|---|
| Can Brmble see my passwords? | While it listens, the keys of a password pass through it like all others. It compares each one with your talk key and wipes it at once. It never puts keys together, so there is no text anywhere |
| Does it store or send my keys? | Only the choice of your talk key is stored, in the settings on your PC. Other keys: no. Not on your PC, not to the server, not in a log and not in an error report. Others only learn that you talk, because they hear you |
| When does it listen? | Only in a call, with push-to-talk on, a key chosen, and while you are not muted or deafened. It also listens for 10 seconds at most when you choose a key, and then only takes a key that you press in Brmble itself |
| How do I stop it? | Mute yourself, leave the call, switch to voice activation, or remove the talk key |
| Does it take keys away from other programs, or change them? | No. It only listens. Your talk key also still does what it did before |
| Does it look at my mouse? | Only if you choose a mouse button as talk key, and that is not decided yet |
| How do I know that this is true? | The source is public. The part that gets the keys is one small file, and automatic tests check the promises in this table that a test can check |
| Can other programs do this too? | Yes. Every program that you start can ask Windows for all keys, without telling you. Brmble tells you |

The settings show the short version next to the choice: *"To hear your talk key while another program is in front, Brmble gets every key you press during a call. It only checks whether it is your talk key. Other keys are never stored or sent. While you are muted it does not listen."*

### 3.2 In the code

1. The event is read into one buffer of fixed size on the stack of the thread.
2. **The first comparison** is with the code of the chosen key (scan code with its prefix). If it is another key, the buffer is wiped (`zeroize`) and the function returns. Nothing after this line can know about other keys, because it gets only "ours went down" or "ours went up".
3. There is no counter of other keys, no time of the last key, no log line and no `Debug` for the event. This is the same in debug builds. Errors carry the number that Windows gives, never an event.
4. The chosen key is a setting. It is stored in the settings, shown in the window, and not in logs or reports.
5. Crash reports: Brmble already asks Windows not to add its memory to them (`avoid_crash_reports`) [read]. If it does crash inside step 1 or 2, at most one key could be on the stack.

What we cannot wipe: Windows keeps the event in its own memory until we have read it, and every program of the user can listen in the same way. A virus scanner or an anti-cheat program may dislike a program that listens without the focus [inferred]; Mumble does the same all the time [read].

### 3.3 When it listens

All of these must be true, and the registration ends (`RIDEV_REMOVE`) as soon as one is not:

- there is a call, and it is connected;
- push-to-talk is on, and a key is chosen;
- the user is not muted and not deafened.

There is one exception: while the user chooses a key in the settings, for 10 s at most (section 6). **A muted Brmble hears no keys either.** If the registration fails, the window says that the key does not work, and the talk button stays.

**The mouse** is only registered if a mouse button is chosen. Then Brmble gets every movement and click as well, thrown away at the same line. This goes further than what was agreed: open choice 2.

## 4. What Raw Input sees

| Situation | Sees it? | What happens |
|---|---|---|
| Normal programs and games | Yes. Exclusive full screen makes no difference for Raw Input [inferred] | Works. One game in the real test |
| A game that takes the keys with a hook | A key that a low-level hook swallows gives no Raw Input at all, says one developer ([CodeProject](https://www.codeproject.com/Messages/4746044/Very-nice), seen as a search result only) | The key does nothing |
| A program with administrator rights in front | No, going by the remark in Mumble. Microsoft's pages do not say it. `GetAsyncKeyState` then always says "up" [read] | A hold ends within 50 ms. A new press probably does nothing. The settings say so |
| Lock screen, question for administrator rights | No, that is another desktop [inferred] | A hold ends |
| Another user on this PC | No: another session [inferred] | A hold ends |
| Brmble runs in a remote desktop session | Yes, the keys that arrive there [inferred] | Works. Connecting or disconnecting ends a hold |
| Brmble runs here, a remote desktop is in front | Not certain: that program can take keys with a hook [inferred] | Not promised |
| Keyboard with its own driver or macros | If it acts as a keyboard, yes. Keys that only its own program knows do not exist for us [inferred] | Such a key can be mapped to F13-F24, which nothing else uses |
| Keys that another program makes (`SendInput`) | Yes [memory] | They count. Programs of mice and pedals work like that, and a program that wants to listen in does not need our key |
| Extra mouse buttons | Buttons 4 and 5 as part of the mouse [read]. More buttons only if they act as keys | Open choice 2 |
| Game controllers, foot pedals that are no keyboard | Possible, other kind of device | Not in the first version |

**Not advised: the right of Mumble.** `uiAccess` lets a program hear keys above programs with administrator rights. It needs a signature that Windows checks, and by default a place in `Program Files` [[read](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/settings-and-configuration)]. It also gives Brmble more power over other programs than a voice client needs. Running Brmble as administrator would work too and is worse. The text in the settings says what helps: voice activation.

## 5. A key that stays down

The rule: **if Brmble is not certain that the key is down, the microphone is closed.**

### 5.1 The layers

1. **The "up" of Raw Input.** Closes at once. This is the normal case.
2. **Asking Windows.** Right after the press and then every 50 ms [proposal], `GetAsyncKeyState` for this one key. "Up" only counts after it said "down" once in this hold, the same rule that the talk button uses today. It repairs a lost "up", and it says "up" by itself on another desktop or below a program with more rights [read].
3. **Events that end a hold at once**, whatever layer 2 says: see the table.
4. **The lease.** Every round of layer 2 also writes "held until now + 300 ms" [proposal] into one atomic number. The audio thread reads it at every block and at least every 30 ms while it sends [read]. If the time has passed, it releases the key as of that moment. So a key thread that hangs, crashes or gets no processor closes the microphone. The audio thread does not lock or wait for this.
5. **The longest hold.** For what nobody can see. See open choice 3. The rules get "somebody speaks" from the detector through a value of its own, because reading the level meter takes the peak away from the window [read].

If the lease ran out only because the PC was busy, the thread presses the key again, and the user loses a gap and not the rest of the sentence. For this all three must hold: the thread was late by less than 2 s [proposal], nothing of layer 3 happened, and Windows says now that the key is down.

### 5.2 Every way to get stuck

"Until closed" is the time until the microphone counts as released. After that a word that is being spoken may still end, for 200 ms at most (the `tail` of the engine). [inferred, from the numbers above]

| What happens while the key is down | What closes it | Until closed |
|---|---|---|
| The "up" is lost | Layer 2 | 50 ms |
| The session locks, another user, a remote session starts or ends | `WM_WTSSESSION_CHANGE`, any code; layer 2 | 50 ms |
| Windows asks for administrator rights. There is no message for a locked session then [inferred] | Layer 2. Also asked every 50 ms: can we open the desktop that gets the input? | 50 ms |
| A program with administrator rights comes in front | Layer 2 | 50 ms |
| The keyboard is pulled out, or its receiver | `WM_INPUT_DEVICE_CHANGE`: any keyboard that goes, ends a hold | at once |
| The PC goes to sleep | The suspend message. If it comes too late: the lease, right after waking up | before sleep, or 330 ms after it |
| The user mutes, deafens, changes mode or key, hangs up | `Call`, before it does anything else | at once |
| The connection drops and comes back, or the call is replaced | `Call`. The key must be pressed again | at once |
| The user changes channel, or is moved | `Call`. The other channel should not hear the second half of a sentence [proposal] | at once |
| The key thread hangs, panics, or its queue is full | The lease | 330 ms |
| The audio thread hangs | No sound leaves. `release` then also mutes, as today [read] | at once |
| Reading an event fails | Counts as "up" | at once |
| Windows never said "down" for this hold, and the "up" is lost as well | A hold that Windows does not confirm ends after 10 s [proposal] | 10 s |
| **A wireless keyboard dies or goes out of reach, the receiver stays** | Only the longest hold: Windows itself believes that the key is down [inferred] | open choice 3 |
| Something lies on the keyboard | The same. That key is really down | open choice 3 |

### 5.3 After a hold that ended by itself

A held key repeats its "down" [read], so without a rule the next repeat would open the microphone again. The rule: a "down" starts a new hold only

- after an "up" of that key, or
- if that key was silent for 1.1 s [proposal]. A keyboard repeats faster than that: the longest first wait that Windows offers is about 1 s [memory]. This is needed because the "up" can happen on the lock screen, where we do not hear it.

The same rule holds right after the start of listening, if Windows says that the key is down at that moment. The only thing remembered for this is the last time of the **chosen** key. The price: a real press within 1.1 s after such an end can be missed if its "up" was lost.

**The user sees it.** When something other than the user ended a hold, the voice bar shows for some seconds that the microphone is closed, and why. No sound.

## 6. Choosing the key

1. The user clicks "Choose a key". A hold ends, and talking with the key is off until this is over.
2. The same reader listens, but accepts only events that Windows marks as "your own program is in front" (`RIM_INPUT` [read]). So a password that is typed elsewhere can never become the key.
3. The first key that goes down is taken. Listening ends then, or on Esc, when the window loses the focus, or after 10 s.
4. The window shows the name of that key in the present keyboard layout (`GetKeyNameTextW`). The key works after it was let go.

The key is chosen and recognised by the same code, so both see the same number, also for unusual keyboards. This number is the **scan code with its prefix: the place on the keyboard**. What the layout prints there does not matter for the choice, only for the name that is shown.

| Key | Rule |
|---|---|
| **One key only**, no combinations | Other keys that are down at the same time are ignored: whoever holds Shift to run can still talk. Combinations would mean that we also follow other keys |
| Ctrl, Alt, Shift | Allowed. Left and right are different keys. While the user talks, they change what other keys do in the program in front. Windows may show its questions for Sticky Keys or Filter Keys after many or long presses of Shift [memory], and we say so |
| **AltGr** | On layouts that have it, Windows adds a left Ctrl of its own [memory], also on US International. Whether Raw Input shows that Ctrl is not known. If it does, **AltGr would open the microphone for whoever chose the left Ctrl**, so this is in the real test. Repair if needed: refuse the left Ctrl if the layout has AltGr |
| Caps Lock, Num Lock, Scroll Lock | Allowed, and they still switch. We say so |
| Letters, digits, space, Enter | Allowed with a remark: Raw Input takes nothing away, so the key also types in the program in front |
| Number block | The same key with and without Num Lock, because of the place. For layer 2 we ask with the meaning that the event itself carried |
| Pause | Refused: a keyboard sends "down" and "up" together [memory] |
| Esc, both Windows keys | Refused: Esc ends the choice, and the Windows keys open the Start menu and lock the PC |
| Events without a usable code (`0xFF`, too many keys at once) | Ignored, as Microsoft and Mumble do [read] |

Two keyboards: both count as the same key, and the first "up" ends the hold.

## 7. Delay

From the finger to the network:

| Step | Time |
|---|---|
| Keyboard and USB | The same for every program. Not ours, not measured |
| Windows to our thread: `WM_INPUT`, the thread wakes up | Under 1 ms on a quiet PC [inferred]; to be measured |
| Comparison, `Call::press`, order to the audio thread | Under 0.1 ms [inferred]; to be measured |
| Waiting for the audio thread | None that can be heard: the press carries its own time, and the engine applies it to the sound of that moment [read] |

The sound from 20 ms before the press also leaves (`KeyConfig::lead`) [read]. So the way to `press` costs nothing as long as it is shorter than that. **Target [proposal]: 99.9% of the presses reach the audio thread within 2 ms, and all within 10 ms, also with all processors busy.**

**How it is measured without the owner:**

1. *Rules, imagined clock:* the number of samples before the press is exact in the packets.
2. *The real thread and window, no real key:* a test posts a private message to **its own** window. The message goes through the same loop and the same code after the first comparison. Measured: from the post to `press`, and to the audio thread, 10,000 times, with and without load. This needs no registration, reads no keyboard and sends nothing to the desktop. It does not contain the step inside Windows that makes the event.
3. That last step can only be seen with real presses. The real test in section 8.3 does not measure it either: it would need hardware that knows when the key went down.

## 8. Building and tests

### 8.1 Steps, one PR each

| # | Contents | Needs |
|---|---|---|
| 1 | Rules, imagined keyboard, shared part of `Call`, lease. No platform code | `main` |
| 2 | Reader for Windows and choosing a key, a small test program, delay measurement | Step 1. `windows/input.rs` of the app branch already asks for the state of keys; whoever merges second joins the two |
| 3 | Window: choose a key, show it, say why a hold ended | Step 2 and the app on `main` |
| 4 | Mouse buttons, with a measurement of the cost at 1,000 to 8,000 movements per second | Open choice 2 |

The real test is after step 2, before anybody uses it.

### 8.2 Automatic tests

They use an imagined keyboard and an imagined clock. **No test and no CI job registers for real keys.** The function that does is not reachable from tests, and a test checks that starting a call without a chosen key never asks for a source.

- Every row of the table in 5.2, each with a limit on the sound that leaves after it, counted in packets behind a `Call` on imagined devices.
- The same rows with the "up" missing, late, double, or before the "down".
- Random series of events, lost events and pauses, one million steps: whenever the imagined key is up, the microphone is closed within the limit. This is the test for "never stays on the air".
- Repeats after a hold that ended by itself never open the microphone; a real press does.
- Other keys: a series with a million of them gives the same state, the same output and the same memory as one without.
- A key thread that stops in the middle of a hold: the lease closes it. One that is late gives a gap and goes on.
- Listening starts and stops exactly with the list in section 3.3.
- Choosing: Esc, focus, 10 s, refused keys, and a key pressed in another program is not taken.
- The promises of section 3.1: another key leaves no trace in the state, the output, the logs and the error texts, in debug builds too; muted means not registered.
- Decoding of events from bytes: wrong sizes and kinds, all prefixes, several button changes in one event.
- The window on Windows without registration: it starts, takes its private message, stops, and a second reader is refused.

### 8.3 The one real test

**Not to be run without the agreement of the owner, who presses the keys. No program sends any.** It is a program in a console window, about 10 minutes. It uses imagined devices, so no microphone opens, nothing can be heard and no server is needed. It changes no settings. It prints one line for each hold of the **chosen** key: number, length, why it ended, and whether Windows confirmed it. It prints and stores nothing about other keys, and it stops after 15 minutes by itself.

The key is F8, or another one that does nothing in the game, except in step 8. Not Ctrl, Alt or Shift: these would turn the letters of step 2 into commands, and could keep step 4 from locking.

| # | The owner does | Expected |
|---|---|---|
| 1 | Another program in front. Press 20 times, some very short | 20 holds, all ended by "up" |
| 2 | Hold for 10 s and type some letters in Notepad meanwhile | 1 hold, about 10 s, confirmed |
| 3 | Hold with a game in front, 20 presses | 20 holds. Note if they were not confirmed |
| 4 | Hold, and lock with Windows+L. Let go on the lock screen, and unlock | Ended by the lock. Nothing opens after unlocking |
| 5 | The same, but keep holding until after unlocking | Ended by the lock. It stays closed until the key goes up |
| 6 | Hold, and start Notepad with "Run as administrator" (the question appears) | Ended within 50 ms of the question |
| 7 | Notepad as administrator in front: 5 presses. Then hold in a normal window and click on that Notepad | **Not known:** 0 or 5 holds. The last hold ends at the click |
| 8 | Choose the left Ctrl. Press AltGr 5 times | **Not known:** 0 is good, 5 means the repair from section 6 |
| 9 | Hold, and pull out the keyboard or its receiver. Put it back | Ended by the removal. The key works again |
| 10 | Only with a wireless keyboard: hold, and switch the keyboard off | Closed by the longest hold, or earlier. Shows what Windows does |

What is not certain without it: steps 3, 7, 8 and 10. All others only confirm. The shortest useful version is 1, 4, 6, 7 and 8, about 4 minutes.

## 9. Open choices

| # | Question | Advice |
|---|---|---|
| 1 | Raw Input, or only asking for one key every 5 ms? See section 1 | **Raw Input**, as agreed. It is safer against talking by accident. Polling only if "Brmble never receives other keys" weighs more |
| 2 | **Mouse buttons 3, 4 and 5 as talk key?** Brmble then also gets every movement and click while it listens. The agreement was about keys | **Yes, as a separate step**, only if the user chooses such a button, with one sentence about it next to the choice. The left and right buttons never. Measure the cost first |
| 3 | **Longest hold.** Only for a keyboard that dies or something that lies on it | **Both limits: 30 s without speech, and 2 minutes in total**, with a notice. Who talks longer lets go for a moment. The detector already runs with push-to-talk [read]. Without the first limit, a dead keyboard sends the room for 2 minutes |
| 4 | May the audio thread close the microphone by itself if the key thread is silent for 300 ms? | **Yes.** It costs a gap if the PC stalls, and it is the only layer that does not trust the key thread |
| 5 | Programs with administrator rights in front: accept that the key does not work there? | **Yes, and say it in the settings.** Look again when Brmble has an installer and a signature |
| 6 | Only single keys in the first version? | **Yes.** Combinations would mean following other keys too |

For the owner: 2, 3 and 5, and later the date of the real test. 1 was answered already and is here because the comparison belongs to it. 4 and 6 are technical.

## Sources

Microsoft: [RAWINPUTDEVICE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawinputdevice), [RegisterRawInputDevices](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerrawinputdevices), [WM_INPUT](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-input), [WM_INPUT_DEVICE_CHANGE](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-input-device-change), [RAWKEYBOARD](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawkeyboard), [RAWMOUSE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawmouse), [scan codes and repeats](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-keyboard-input), [GetAsyncKeyState](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getasynckeystate), [session messages](https://learn.microsoft.com/en-us/windows/win32/termserv/wm-wtssession-change), [suspend messages](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registersuspendresumenotification), [low-level hooks](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc), [message-only windows](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features).

Mumble 1.5.939: [GlobalShortcut_win.cpp](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/GlobalShortcut_win.cpp), [GlobalShortcut.cpp](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/GlobalShortcut.cpp), [Settings.h](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/Settings.h), [MainWindow.cpp](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/MainWindow.cpp). Read only: no code is taken over.

Old Brmble: `src/Brmble.Client/Services/Voice/Input/InputRouter.cs` and its issues #99, #497, #537 and #538.
