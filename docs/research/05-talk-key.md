# A talk key that works everywhere

Plan, corrected after its review. Date: 2026-12-27. It fills in step 4 of the plan for the window (`04-app.md`, on the branch `feat/m8-app-connect`).

Marks: **[read]** in source code or in the documentation of Microsoft, **[inferred]** reasoning, **[memory]** not checked again, **[proposal]** a number I chose, **[measured]** on one PC, in the way that stands beside it. The keys were tried twice with a real keyboard (section 8.3). **No real mouse was read for this document**: what it measures about a mouse was done with made-up events.

Agreed with the owner: the key also works while another program has the focus, Brmble sees every key press through Raw Input, it keeps nothing, and there is no default key.

Buttons of the mouse were added on 2026-12-28, see [section 4.1](#41-a-button-of-the-mouse). What the rest says about the key is also true for such a button, unless that section says something else.

## Summary

- **Two witnesses to talk, one to stop.** Only a real "down" event of the chosen key opens the microphone. While it is open, Brmble asks Windows every 50 ms whether that key is still down. The first of the two that says "up" closes it.
- **No answer means closed.** The thread that reads the key has to say "still held" again and again. If it hangs, the audio thread closes the microphone by itself after 300 ms.
- **After a hold that Brmble ended itself, the microphone stays closed** until the key has really been up.
- **One case is left that no program can see:** a wireless keyboard that dies while the key is down. Windows itself then believes that it is held. 30 seconds without speech end that.
- **Other keys** get as far as one comparison in one buffer, which is then wiped. Brmble listens only while a call can use the key.
- **While a program with administrator rights is in front, the key does not work** [seen by the owner in the real test], and a hold ends when it comes in front [measured]. Mumble solves this with a signed program and a special right; I advise against that for now.
- **The wheel button and the side buttons of a mouse can be the talk key too.** Brmble then gets the mouse and no keys. The questions about how it should work were answered, see [section 9](#9-decisions).
- **The buttons are built and reviewed, but not tried with a real mouse** (section 8.4). It is not known whether a game hides the button from Brmble: then it is useless there, because each hold ends after 50 ms. And the work of a moving mouse is above the limits that this document proposes (section 7).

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
| A wrong "down" from Windows | Changes nothing | Opens the microphone. **Whether this happens for keys is not proven:** the old client saw it for mouse buttons only, and the failures that Microsoft describes all say "up" [read] |
| A lost "up" | Closed within 50 ms | Closed within 5 ms |
| Delay | One message | 2.5 ms on average, 5 ms at most, and not audible because of the 20 ms before the key [inferred]. But a normal timer of Windows only wakes up every 15.6 ms [memory], so it needs a special one |
| Which key | The place on the keyboard | The meaning in the present layout, so another layout or Num Lock can make it another key |
| Work | Nothing while nobody types | 200 times per second, all through the call |

**Decided: Raw Input.** The microphone then opens only on an event that really came from a key. This is a careful choice and not a proven difference, so the program of the real test (section 8.3) also writes down what Windows answers for the chosen key. If those answers are always right, polling stays a good alternative that never receives another key.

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
- It registers keyboards with exactly `RIDEV_INPUTSINK` (also without the focus) and `RIDEV_DEVNOTIFY` (a keyboard came or went) [read]. **Never `RIDEV_NOLEGACY`:** that would take the normal key messages away from our own window. A test checks the flags. The registration ends with `RIDEV_REMOVE`, which needs an empty window handle [read].
- It asks for messages about the session and about sleep, and for two events: another desktop (`EVENT_SYSTEM_DESKTOPSWITCH`) and another window in front (`EVENT_SYSTEM_FOREGROUND`) [read]. It does not look which window that is.
- It has a raised priority, but below the audio threads. It never opens a file, never writes a log and never waits for the window of the app.
- While the key is up it sleeps. While the key is down it wakes every 50 ms, and also as long as a hold that Brmble ended waits for its "up".
- **There can be one per process:** Windows keeps one window per kind of device, the last one that asked [read]. A second reader is refused with an error. GPUI 0.3.0 does not use Raw Input, hooks or `GetAsyncKeyState` [read], so there is no conflict.

**The moment of the key.** The thread itself calls `Call::press` and `release`, not the worker of the app, and these read the clock of the call as their first step [read]. So the moment is that of the arrival of the message. Windows also puts a time in the message, but that one moves in steps of 10-16 ms [memory], which is worse than the wait it would repair.

**Talk button and key at the same time.** The engine knows one key. Letting go of either one ends the hold. That can cut somebody off who does both, and never leaves a microphone open. If the button goes up while the key is down, the key has to go up before it counts again, and the bar says so. Only the key has a lease (section 5); the talk button keeps the rules of its window.

## 3. Privacy

### 3.1 For everybody who uses Brmble

**Why does a voice program see my keys at all?** You hold a key to talk while a game or another program is in front. Windows then gives keys to that program and not to Brmble. A program can ask Windows to get the keys as well. In the way that we use, called Raw Input, it then gets all keys and cannot ask for just one. So Brmble gets every key, compares it with your talk key, and throws it away if it is another one. There is a way to ask about one key only, again and again. Section 1 compares the two and says why we chose this one.

**What if I do not want that?** Then nothing happens: Brmble comes without a talk key. As long as you choose none, Brmble only gets what you type in its own window, like every program. Voice activation and the talk button in the window work without it.

**And the talk button in the window?** While you hold it, Brmble asks Windows again and again whether you still do. It asks about the one thing that you hold it with: the mouse button, Space or Enter. Without that it could miss that you let go over another window. It asks about nothing else, and stops when you let go. This is the same with and without a talk key.

| Question | Answer |
|---|---|
| Can Brmble see my passwords? | While it listens, the keys of a password pass through it like all others. It compares each one with your talk key and wipes it at once. It never puts keys together, so there is no text anywhere |
| Does it store or send my keys? | Only the choice of your talk key is stored, in the settings on your PC. Other keys: no. Not on your PC, not to the server, not in a log and not in an error report. Others only learn that you talk, because they hear you |
| When does it listen? | Only in a call, with push-to-talk on, a key chosen, and while you are not muted or deafened. When one of these ends, Brmble tells Windows to stop, normally within some milliseconds. If Windows refuses, Brmble looks at no key that still comes, tries again, and tells you in the window. If that does not help either, it ends the part of itself that gets the keys. It also listens for 10 seconds at most when you choose a key, and stops when you go to another program. Windows then only gives it the keys that you press in Brmble itself |
| How do I stop it? | Mute or deafen yourself, leave the call, switch to voice activation, or remove the talk key |
| Does it take keys away from other programs, or change them? | No. It only listens. Your talk key also still does what it did before |
| Does it look at my mouse? | Only if you choose a button of the mouse as your talk key. Brmble then gets every movement and click of your mouse, at the same moments as it would get your keys, and it gets no keys. It looks at one thing: did this button go down or up? It does not look at where the mouse is or what you click, and it keeps, counts and sends nothing of it. With a key as talk key Brmble gets nothing of the mouse. While you choose, it gets both for 10 seconds at most, and only what happens in Brmble itself. And while you hold the talk button in the window with the mouse, it asks whether that button is still down |
| How do I know that this is true? | The source is public. The part that gets the keys is one small file, and automatic tests check the promises in this table that a test can check |
| Can other programs do this too? | Yes. Every program that you start can ask Windows for all keys, without telling you. Brmble tells you |

The settings show the short version next to the choice: *"To hear your talk key while another program is in front, Brmble gets every key you press during a call. It only checks whether it is your talk key. Other keys are never stored or sent. While you are muted or deafened it does not listen."*

Below it stands that there is another choice: *"You can also choose the wheel button or a side button of your mouse. Brmble then gets every movement and click of your mouse during a call, and no keys."*

While Brmble waits for the choice, it listens in another way than during a call. So this stands in the place of the first text then: *"While you choose, for 10 seconds at most, Brmble gets every key, mouse movement and click in its own window, even if you are muted or not in a call, and keeps only your choice."*

Whoever chose such a button reads this in the place of both: *"To hear this button while another program is in front, Brmble gets every movement and click of your mouse during a call, and no keys. It only checks whether it is this button. Nothing else is stored or sent. While you are muted or deafened it does not listen."*

### 3.2 In the code

1. The event is read into one buffer of fixed size on the stack of the thread.
2. **The first comparison** is with the code of the chosen key (scan code with its prefix). If it is another key, the buffer is wiped (`zeroize`) and the function returns. Nothing after this line can know about other keys, because it gets only "ours went down" or "ours went up".
3. There is no counter of other keys, no time of the last key, no log line and no `Debug` for the event. This is the same in debug builds. Errors carry the number that Windows gives, never an event.
4. The chosen key is a setting. It is stored in the settings, shown in the window, and not in logs or reports.
5. Crash reports: `avoid_crash_reports` asks Windows to make none, and to leave out the heap if it makes one all the same. That does not leave out the stacks [read], and the buffer is on one. The wipe empties that buffer. It does not reach single numbers of the last key that the processor still has in a register, or that the compiler put somewhere else on the stack; they stay until something else takes their place [inferred]. So a report can hold the key that is being compared at that moment, or parts of the last one before it, but no row of keys. The app has to call that function as well; today only `brmble-cli` does.

**The mouse goes the same way.** An event of a mouse goes into the same buffer and is wiped in the same way. From its 48 bytes the code reads the kind, the size and the 16 bits that say which buttons changed. It never reads the movement.

What we cannot wipe: Windows keeps the event in its own memory until we have read it, and every program of the user can listen in the same way. A virus scanner or an anti-cheat program may dislike a program that listens without the focus [inferred]; Mumble does the same all the time [read].

### 3.3 When it listens

All of these must be true, and the registration ends (`RIDEV_REMOVE`) as soon as one is not:

- there is a call, and it is connected;
- push-to-talk is on, and a key is chosen;
- the user is not muted and not deafened.

"Connected" and "not muted" include what the server says: a user whom the server muted, or who may not speak in this channel, cannot use the key either.

**Only the device of the talk key is registered:** the keyboard for a key, and the mouse for a button of the mouse. If Windows does not stop giving the one, the other does not begin. A mouse would not take the place of the keyboard, and nobody would know that keys still come.

There is one exception: while the user chooses a key in the settings, for 10 s at most (section 6), both are registered, and without `RIDEV_INPUTSINK`. If one of the two cannot be had, neither is used. **A muted Brmble hears no keys and no mouse.** If the registration fails, the window says that the key does not work, and the talk button stays.

**The end of the registration can fail too.** Then Windows goes on giving keys, and nothing may say that Brmble does not listen. From that moment no event is read, not even to compare it. Brmble asks again after a second and after two, and the window shows the problem. After the third time the key thread ends, and its window with it, so Windows has nobody left to give a key to [inferred]. The key then has to be chosen again.

The thread looks at every turn whether the call wants something else, and not only when no more keys come. So somebody who types without a pause cannot delay the end.

## 4. What Raw Input sees

| Situation | Sees it? | What happens |
|---|---|---|
| Normal programs and games | Yes. Exclusive full screen makes no difference for Raw Input [inferred] | Works. One game in the real test |
| A program that takes keys away or gives them another meaning with a hook | A key that a low-level hook swallows gives no Raw Input at all, says one developer ([CodeProject](https://www.codeproject.com/Messages/4746044/Very-nice), seen as a search result only) | A key that it takes away does nothing here. A key that it makes counts, see `SendInput` below |
| A program with administrator rights in front | No. `GetAsyncKeyState` then always says "up" [read]. In the real test it went from "down" to "up" when such a window came in front, 2 times, and no "down" was seen in 8 s with one in front [measured, section 8.3] | A hold ends when that window comes in front. A new press does nothing. The settings say so |
| Lock screen, question for administrator rights | No, that is another desktop [inferred] | A hold ends |
| Another user on this PC | No: another session [inferred] | A hold ends |
| Brmble runs in a remote desktop session | Yes, the keys that arrive there [inferred] | Works. Connecting or disconnecting ends a hold |
| Brmble runs here, a remote desktop is in front | Not certain: that program can take keys with a hook [inferred] | Not promised |
| Keyboard with its own driver or macros | If it acts as a keyboard, yes. Keys that only its own program knows do not exist for us [inferred] | Such a key can be mapped to F13-F24, which nothing else uses |
| Keys that another program makes (`SendInput`) | Yes [memory] | They count. Programs of mice and pedals work like that, and a program that wants to listen in does not need our key |
| Mouse buttons | The wheel button and two side buttons as part of the mouse [read]. More buttons only if they act as keys | See section 4.1. The programs of most mice can turn a button into F13-F24 [memory], and that is a key |
| Game controllers, foot pedals that are no keyboard | Possible, other kind of device | Not in the first version |

### 4.1 A button of the mouse

**Which ones:** the wheel button, the back button and the forward button. Windows calls them 3, 4 and 5, and so do the settings (`mouse:4`); the window uses the words. Left and right cannot be chosen, and a settings file with one of them has no talk key. If the program of the mouse turns a button into a key and sends that as a short tap, holding the button does not work.

**Where a button is not like a key:**

| | Key | Button |
|---|---|---|
| While it is held | Repeats its "down" | Says nothing more [read] |
| One event | One change | Can have several: ours, the left button and the wheel. Mumble missed those, see section 1. We look at each bit. "Down" and "up" of our button in one event counts as "up" |
| Windows never says that it is down | The hold goes on if Windows never confirmed this key, because there are keys that it does not know | **The hold always ends after 50 ms, also the first one.** Windows has to know its own mouse buttons. If the "up" of such a hold got lost, nothing would find it |
| What is asked about | The meaning of the key | One of three fixed codes. They are the buttons as they are built, so swapping left and right changes nothing [read] |

**What can go wrong,** besides the table in section 5.2, which counts for a button too:

| What happens | What Brmble does |
|---|---|
| The mouse or its receiver is unplugged | Any mouse that goes ends the hold, at once |
| A wireless mouse is switched off, and the receiver stays | Windows believes that the button is down [inferred]: 30 s without speech |
| The user has two mice | They count as one, and the first "up" ends the hold |
| The program of the mouse swallows only the "up", or changes its profile in the middle of a hold | 50 ms. If Windows then believes that the button is down: 30 s without speech |
| **A game reads the mouse in a way that hides the button from `GetAsyncKeyState`** | Each hold ends after 50 ms, from the first press on. That is safe, and the button is useless there. Whether any game does this is not known. OBS asks in the same way about the same buttons [read] |
| Windows wrongly says "down", as the old Brmble saw | Never opens. If it says so when another window comes in front, the next press is lost. A button only reports changes, so its "down" would prove that it was up. A rule for that is possible and was left out: one mistake in it could open the microphone. If the real test shows that presses are lost, we look at it again |
| Windows gives the movements to programs in the background less often, and puts several together ([read](https://blogs.windows.com/windowsdeveloper/2023/05/26/delivering-delightful-performance-for-more-than-one-billion-users-worldwide/), Windows 11) | Several changes in one event are normal, see above. Whether a click then comes later is not known |

**Not advised: the right of Mumble.** `uiAccess` lets a program hear keys above programs with administrator rights. It needs a signature that Windows checks, and by default a place in `Program Files` [[read](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/settings-and-configuration)]. It also gives Brmble more power over other programs than a voice client needs. Running Brmble as administrator would work too and is worse. The text in the settings says what helps: voice activation.

## 5. A key that stays down

The rule: **if Brmble is not certain that the key is down, the microphone is closed.**

### 5.1 The layers

1. **The "up" of Raw Input.** Closes at once. This is the normal case.
2. **Asking Windows.** Right after the press and then every 50 ms [proposal], `GetAsyncKeyState` for this one key. "Up" only counts after it said "down" once **for this key**, in this hold or in an earlier one. If that was only remembered for the hold, one mistake would stay open: the "up" was lost, asking found that, and then a repeat of the "down" comes that waited somewhere. Windows never confirms that hold, and nothing ends it. So a hold that Windows does not confirm within 50 ms ends, if it confirmed this key before. The question right after the press can be too early, so it can only confirm. Asking repairs a lost "up", and it says "up" by itself on another desktop or below a program with more rights [read]. **For Ctrl, Shift and Alt the event does not say left or right, so we ask with the code that `MapVirtualKey(..., MAPVK_VSC_TO_VK_EX)` makes from the place of the key** [read]. With the common code, a lost "up" of the right Ctrl would stay unseen while the left one is down.
3. **Events that end a hold at once**, whatever layer 2 says: see the table.
4. **The lease.** Every round of layer 2 also writes "held until now + 300 ms" [proposal] into one atomic number. The audio thread reads it at every block and at least every 30 ms while it sends [read]. If the time has passed, it releases the key as of that moment. So a key thread that hangs, crashes or gets no processor closes the microphone. The audio thread does not lock or wait for this. It also asks for the sound of section 5.3, because the key thread may never come back.
5. **30 seconds without speech** end the hold. Any speech that the detector hears starts the 30 seconds again, so a long story is never cut off, and there is no limit on the total time. This is for what nobody can see. If people talk near a dead keyboard, the microphone stays open; the voice bar shows that.

**How the key thread hears that the audio thread ended the hold.** The audio thread puts a mark in the place of the lease. The key thread only renews a lease that is still its own, so it finds the mark within 50 ms, ends the hold on its side and tells the window why.

### 5.2 Every way to get stuck

"Until closed" is the time until the microphone counts as released. After that a word that is being spoken may still end, for 200 ms at most (the `tail` of the engine). **Not if the server ended it or the user is in another channel:** then nothing leaves any more, also not the last word after a key that went up just before. [inferred, from the numbers above]

| What happens while the key is down | What closes it | Until closed |
|---|---|---|
| The "up" is lost | Layer 2 | 50 ms |
| The "up" is lost, and a repeat of the "down" comes after that | Layer 2, if Windows ever confirmed this key | 50 ms |
| The "up" of the right Ctrl is lost while the left Ctrl is down, or the other way round. The same for Shift and Alt | Layer 2, because it asks for the right one of the two | 50 ms |
| The session locks, another user, a remote session starts or ends | `WM_WTSSESSION_CHANGE`, any code; layer 2 | at once, or 50 ms |
| Windows asks for administrator rights | `EVENT_SYSTEM_DESKTOPSWITCH`: "the active desktop has been switched" [read]; layer 2 | at once, or 50 ms |
| A program with administrator rights comes in front | Layer 2, asked at once when another window comes in front | while the change of window is handled [measured, 2 times], or 50 ms |
| The keyboard is pulled out, or its receiver | `WM_INPUT_DEVICE_CHANGE`: any keyboard that goes, ends a hold | at once |
| The PC goes to sleep | The suspend message. If that comes too late or never: the lease, right after waking up. The key must then go up before it works again | before sleep, or 330 ms after it |
| The user mutes, deafens, changes mode or key, hangs up. **He takes that back at once** | `Call`, before it does anything else. It counts the changes, so the key thread also sees what is over already | at once |
| **The server mutes the user or takes away the right to speak**, or the connection drops. **It ends while the key is still held** | The audio thread ends the hold when voice becomes impossible. What the server gives back later does not open the microphone: the key must be pressed again. The network thread counts after every message, so it also ends if both come together | 10 ms |
| **The key goes down while the user is muted**, or in another channel, or while the server does not let him speak, **and the key thread only looks when that is over** | Each such change makes the thread begin anew, also if all is as before when it looks, and also without a hold. It throws away the presses that wait, and the key has to go up before it counts | It never opens |
| The call is replaced | A new call starts with nothing held | at once |
| The user changes channel, or is moved, also if he is back at once | The same as a mute by the server. The other channel should not hear the second half of a sentence [proposal] | 10 ms |
| **The microphone stops and comes back**, for example because another device was chosen | Nothing: the key is still down, and the user wants to be heard with the new one. The utterance ends, and a new one starts [read]. All layers go on | - |
| The key thread hangs or panics | The lease. After a panic its end, which is earlier | 330 ms |
| The network thread panics | Its end says that voice is impossible | 10 ms |
| The audio thread hangs | No sound leaves. When it comes back, the lease has run out, and it looks at that before it takes sound | at once |
| Reading an event fails | Counts as "up" | at once |
| **Another program gives the key another meaning** and takes it away with a hook | If it takes the "down": nothing opens. If it starts in the middle of a hold and takes only the "up": Windows itself then believes that the key is down [inferred], so layer 5 | 30 s without speech |
| Windows never says "down" for this key | Nothing yet: the hold goes on. Ending it after some seconds would cut off the same people every time. The "up" ends it | - |
| The same, and the "up" is lost as well | Layer 5, and all events of layer 3 | 30 s without speech |
| **A wireless keyboard dies or goes out of reach, the receiver stays** | Layer 5: Windows itself believes that the key is down [inferred] | 30 s without speech |
| Something lies on the keyboard | The same. That key is really down | 30 s without speech |
| The key goes down and up, and the user is in another channel, before the audio thread looks | The order says where and when it was given, and does not count anywhere else | It never opens |

**Known, and left as it is:**

- When the user gets into another channel, one last packet that fades out still leaves (10 ms by default), and so does what is between the audio thread and the network thread. The server puts everything that is still on its way into the new channel, and that is more.
- If the key thread hangs *and* the server ends the hold within the 300 ms of the lease, there is no sound. Those are two faults at once, and the window shows the mute.
- After an ordinary unmute a press counts at once, because the thread starts to listen anew. A press in the first 50 ms does not count after a change of channel, and after a mute that was already over when the key thread looked. The key then has to go up first.
- If the user unmutes while he holds a key that Windows never calls "down", its next repeat opens the microphone. For all other keys, and for the mouse, he has to let go first [inferred from the code, not tested]. He really holds his talk key then.
- If the loudspeaker goes away in the middle of the sound and is back within a second, the rest is played.
- While somebody types other keys, the question after a change of window waits behind them. During a hold the regular question still comes after 50 ms. If an "up" was lost and the user presses again within that time, the key is down in the end, and the hold goes on.
- A key that is held repeats itself every 33 ms, after half a second (*calculated* from two measured holds on one PC: 2.115 s with 49 repeats, and 3.240 s with 83). Windows can be set to as slow as every 500 ms [memory]. If it is slower than 50 ms, *and* Windows still says "up" after unlocking for a key that is held, its next repeat opens the microphone. The same can happen at any speed if the key went down less than half a second before unlocking, because it does not repeat itself yet. The user really holds the key then, so the rules allow this.
- Brmble asks about the key when another window comes in front, and that can meet a press that has just begun. The keys that wait are heard before that question. So a press only gets lost if it comes in the microseconds between the two, and then the next one works. The other way round, a repeat that waits there opens the microphone although the key went down in a program with administrator rights. That takes a thread that is late, and a user who holds his talk key.

### 5.3 After a hold that ended by itself

One rule for every hold that Brmble ended itself, whatever the reason: **the microphone stays closed until the key was up.** That is

- a real "up" event, or
- a "down" after Windows said that the key was up.

The second one is needed because the "up" can happen on the lock screen, where we do not hear it. So Brmble goes on asking every 50 ms until the answer is "up".

- *Why not just take the next "down":* a held key repeats its "down", and Raw Input does not mark those as repeats [read].
- *Windows also says "up" when it cannot look*, for example on the lock screen. So when another desktop or another window comes in front, an "up" from before no longer counts, and Brmble asks again, at once. The first version asked too late, see section 8.3.
- **After unlocking, that is not enough.** Nobody knows whether Windows already says "down" at that moment for a key that is still held, and its next repeat would open the microphone. So after everything that ends a hold, also when there was none, the key stays closed until the regular question 50 ms later. **Each repeat in the meantime proves that the key is held, whatever Windows says**, and puts that question off for another 50 ms. A real press in that time is lost. Another window alone does not do this, or the first press after it would be lost.
- *A lease that ran out is no exception.* If the PC was too busy for 300 ms, the rest of the sentence is lost, and the user presses again. Pressing it again by ourselves would open the microphone on the word of `GetAsyncKeyState` alone.
- The same rule holds when Brmble starts to listen: a key that is down at that moment does not count.

**The user sees and hears it.** The voice bar shows for some seconds that the microphone is closed, and why. There is also **a short, soft sound, only for the user**: he looks at his game and not at Brmble. It is made by the playout thread of the call and mixed into what the user hears anyway, so there is no other device and no sound file. It starts only when nothing is being sent any more and stops as soon as something is, so that a microphone near a loudspeaker does not send it. The key thread asks for it, or the audio thread if the lease ran out, and never both for one hold. If the loudspeaker goes away in the middle, the rest is not played later. There is no sound when the user ended the hold: key up, mute, deafen, another mode, or the end of the call.

## 6. Choosing the key

1. The user clicks "Choose a key". A hold ends, and talking with the key is off until this is over.
2. The same reader listens, but it registers **without `RIDEV_INPUTSINK`**. Windows then sends keys only while Brmble has the focus [read]. So a password that is typed elsewhere cannot become the key, and Brmble does not even get it.
3. The first key that goes down is taken. Listening ends then, or on Esc, when the window loses the focus, or after 10 s. The reader itself looks at the focus every 50 ms, and at both once more before a key counts.
4. The window shows the name of that key in the present keyboard layout (`GetKeyNameTextW`). The key works after it was let go.

The key is chosen and recognised by the same code, so both see the same number, also for unusual keyboards. This number is the **scan code with its prefix: the place on the keyboard**. What the layout prints there does not matter for the choice, only for the name that is shown.

| Key | Rule |
|---|---|
| **One key only**, no combinations | Other keys that are down at the same time are ignored: whoever holds Shift to run can still talk. Combinations would mean that we also follow other keys |
| Ctrl, Alt, Shift | Allowed. Left and right are different keys. While the user talks, they change what other keys do in the program in front. Windows may show its questions for Sticky Keys or Filter Keys after many or long presses of Shift [memory], and we say so |
| **AltGr** | On layouts that have it, Windows adds a left Ctrl of its own: `GetAsyncKeyState` says that it is down. **The reader does not hear it as the left Ctrl** [measured, 5 presses in a normal window, US International, one PC], so AltGr does not open the microphone for whoever chose that key. Whether Raw Input leaves it out or gives it another code is not known, and makes no difference here. With polling it would open. If another layout or keyboard does show it: refuse the left Ctrl there |
| Caps Lock, Num Lock, Scroll Lock | Allowed, and they still switch. We say so |
| Letters, digits, space, Enter | Allowed with a remark: Raw Input takes nothing away, so the key also types in the program in front. While the user writes a message in Brmble itself, such a key only types, and the bar says so. A hold from before goes on, and a key that went down in the text has to go up before it counts |
| Number block | The same key with and without Num Lock, because of the place. For layer 2 we ask with the meaning that the event itself carried. If Num Lock or Shift changes that during a hold, the "up" event still ends it |
| Pause | Refused: a keyboard sends "down" and "up" together [memory] |
| Esc, both Windows keys | Refused: Esc ends the choice, and the Windows keys open the Start menu and lock the PC |
| Events without a usable code (`0xFF`, too many keys at once) | Ignored, as Microsoft and Mumble do [read] |

Two keyboards: both count as the same key, and the first "up" ends the hold.

**A button of the mouse** is chosen in the same line and in the same 10 s. Only a click with the left button ends the choice, because that one can never be the talk key. A click beside the line normally takes the focus away from it, and that ends the choice. So the window keeps the other buttons for itself while the user chooses.

**An older Brmble** does not know `mouse:4`. It says once that the talk key is gone, and removes it. All other settings stay.

## 7. Delay

From the finger to the network:

| Step | Time |
|---|---|
| Keyboard and USB | The same for every program. Not ours, not measured |
| Windows to our thread: `WM_INPUT`, the thread wakes up | From the message to the thread: half of them within 0.03 ms, 99% within 0.47 ms, the longest 1.2 ms [measured, see below]. The step inside Windows before it is not measured |
| Comparison, `Call::press`, order to the audio thread | Under 0.1 ms [inferred]; to be measured |
| Waiting for the audio thread | None that can be heard: the press carries its own time, and the engine applies it to the sound of that moment [read] |

The sound from 20 ms before the press also leaves (`KeyConfig::lead`) [read]. So the way to `press` costs nothing as long as it is shorter than that. **Target [proposal]: 99% of the presses reach the audio thread within 2 ms on a quiet PC, and 99% within 10 ms with all processors busy.** There is no limit for each single press: a busy PC can always keep one thread waiting.

**How it is measured without the owner:**

1. *Rules, imagined clock:* the number of samples before the press is exact in the packets.
2. *The real thread and window, no real key:* a test posts a message to **its own** window, with imagined functions for registering and reading. It goes through the same loop, comparison and code as a key. Measured: from the post to `press`, and to the audio thread, 10,000 times, with and without load. This needs no registration, reads no keyboard and sends nothing to the desktop. It does not contain the step inside Windows that makes the event.
3. That last step can only be seen with real presses. The real test in section 8.3 does not measure it either: it would need hardware that knows when the key went down.

**A button of the mouse** goes the same way. The movements that wait before the click come first. With 8,000 movements per second around the clicks, half of the clicks reached the thread within 0.02 ms, 99% within 0.21 ms, and the longest took 0.66 ms.

*Both were measured* on 2026-12-28 with way 2 from above: one run each of 10,000 messages that a test makes, on one PC with Windows 11, in a process below normal priority. The way from there to the audio thread, and a busy PC, were not measured.

**What a moving mouse costs.** A good mouse says 1,000 to 8,000 times per second where it is, and every one of these wakes the key thread. This only happens while a button of the mouse is the talk key and Brmble listens. An automatic measurement with made-up events counts the work of our thread at 0 to 8,000 per second. **Limits [proposal]:** 0.5% of one processor at 1,000 per second, 3% at 8,000, 5 microseconds for each event, and no memory asked for. They are a guard against a mistake of ours.

**The reader does more work than these limits allow** (*measured*, 2026-12-28, five runs on the same PC, below normal priority):

| Movements per second | Of one processor | For each event | Limit |
|---|---|---|---|
| 125 | 0.4% | 32-33 us | 5 us |
| 1,000 | 1.6-1.8% | 16-18 us | 0.5%, 5 us |
| 4,000 | 4.4-6.2% | 11-15 us | 3%, 5 us |
| 8,000 | 8.7-10.4% | 11-13 us | 3%, 5 us |

No memory was asked for. If 5,000 events wait already, each one takes 1.7-1.9 us (two runs). So most of the work is waking the thread up, once for each movement, and not looking at the event. 
**The next step** depends on the owner's own mouse in a game (section 8.4), because Windows 11 may give fewer movements to a program in the background. If the work is over the limits there too, the thread reads at most once every 2 to 4 ms. The 20 ms of sound before the press cover that, so no speech is lost, and the "up" comes at most that much later. From the numbers above that gives about 2% at 8,000 movements per second, which is within the limit, and 0.6-1% at 1,000, which is still a little over it [inferred]. Nothing of this is built. The limits stay as they are, so **this measurement fails today when somebody runs it.**

*Not in it:* the work inside Windows, and the call that really reads the event. The real test (section 8.4) shows that call too, because it prints the work of the thread with a real mouse. Microsoft advises to read many events at once with `GetRawInputBuffer` for such mice [read]. By itself that only saves a part of the 1.7-1.9 us [inferred], because the thread would still wake up for each movement.

## 8. Building and tests

### 8.1 Steps, one PR each

| # | Contents | Needs |
|---|---|---|
| 1 | Rules, imagined keyboard, lease, the sound. No platform code | `main` |
| 2 | Reader for Windows and choosing a key, the program for the real test, delay measurement. **The real reader ran twice, in the real test, the second time with the repair of the first** | Together with step 1. `windows/input.rs` of the app branch already asks for the state of keys; whoever merges second joins the two |
| 3 | Window: choose a key, show it, say why a hold ended, call `avoid_crash_reports` | Step 2 and the app on `main` |
| 4 | Mouse buttons 3, 4 and 5, only for who chooses one, with a measurement of the cost at up to 8,000 movements per second | The first three |

Step 4 is built and reviewed. It goes into the program before its real test (section 8.4), because Brmble only gets the mouse of somebody who chooses a button.

For the keys, the real test came after step 2, before anybody used the key. After its second run the owner agreed that the program listens to the keyboard (2026-12-27), and one PR of its own switched it on.

### 8.2 Automatic tests

They use an imagined keyboard and an imagined clock. **No test and no CI job registers for real keys or for a real mouse.** The functions that register, read an event and ask for the state are given to the reader from outside. So a test can count the calls and look at the flags: `INPUTSINK` and `DEVNOTIFY` in a call, only `DEVNOTIFY` while choosing, never `NOLEGACY`, and `REMOVE` with an empty window.

- Every row of the table in 5.2, each with a limit on the sound that leaves after it, counted in packets behind a `Call` on imagined devices.
- The same rows with the "up" missing, late, double, or before the "down".
- Random series of events, lost events, repeats that come when the finger is up already, and pauses, one million steps: whenever the imagined key is up, the microphone is closed within the limit. This is the test for "never stays on the air".
- Repeats after a hold that ended by itself never open the microphone; a real press does.
- Other keys: a series with a million of them gives the same state, the same output and the same memory as one without.
- A key thread that stops in the middle of a hold: the lease closes it. One that is late stays closed until the key was up.
- The right Ctrl loses its "up" while the left Ctrl is down.
- 30 seconds of silence end a hold, and speech after 29 seconds starts them again. A hold of an hour with speech goes on.
- The sound: once for each hold that Brmble ended, never for one that the user ended, never in a packet, and not while something is sent.
- Listening starts and stops exactly with the list in section 3.3. An end that Windows refuses is tried again and shown, and no key is read in the meantime.
- Choosing: Esc, focus, 10 s and refused keys.
- The promises of section 3.1: another key leaves no trace in the state, the output, the logs and the error texts, in debug builds too; muted means not registered.
- Decoding of events from bytes: wrong sizes and kinds, all prefixes. The buffer comes from outside, so the test sees that it is wiped each time, also after our own key and after an error.
- A button of the mouse: every row of 5.2, the random series and the million other events once more with a button. All 65,536 values that the bits of the buttons can have, for each of the three. An event of a mouse is never a key, and the other way round. A key never registers the mouse, and a button never the keyboard.
- The window on Windows without registration: it starts, takes its private message, stops, and a second reader is refused.

### 8.3 The one real test

**Not to be run without the agreement of the owner, who presses the keys. No program sends any.** It is a program in a console window (`examples/talk_key_check.rs`), about 10 minutes. It uses no audio device and no server, so no microphone opens and nothing can be heard. It changes no settings. It prints one line for each hold of the **chosen** key: number, length, why it ended, and whether Windows confirmed it, at once or some milliseconds later. The last one shows whether the question right after the press comes too early (section 5.1). Enter in its window begins the next part and prints a summary of the one before, so that part 4 is step 4. It also asks every 5 ms what `GetAsyncKeyState` says about that key, and prints when the answer changes. The program does not compare that with the events: whoever reads the output does. That shows whether polling would be good enough (section 1), and it shows presses that the reader missed.

**What it says about other programs is one thing: what kind of window is in front**, at a press and when that window changes. The kinds are this console, a program with more rights, one that may not be asked, another one, or none. It asks Windows for the rights of that program, and for no name, no title and no path. Brmble itself does not do this. It prints nothing about other keys and writes no file itself. Whoever starts it may save what is on the screen, because the times are needed for this plan: only those of the chosen key are in it. It stops after 15 minutes, with `q`, when nobody can type in it any more, or when one of its two threads ends. First it tells Windows to give no keys any more, and then it writes the last summary and whether Windows agreed.

The key is F8, and in step 8 the left Ctrl. The program takes no other one: a letter would also be typed, and Enter also begins the next part.

| # | The owner does | Expected |
|---|---|---|
| 1 | Another program in front. Press 20 times, some very short | 20 holds, all ended by "up" |
| 2 | Hold for 10 s and type some letters in Notepad meanwhile | 1 hold, about 10 s, confirmed |
| 3 | Hold with a game in front, 20 presses | 20 holds. Note if they were not confirmed |
| 4 | Hold, and lock with Windows+L. Let go on the lock screen, and unlock | Ended by the lock. Nothing opens after unlocking |
| 5 | The same, but keep holding until after unlocking. Then let go, and press once | Ended by the lock. It stays closed until the key goes up, and the last press works |
| 6 | Hold, and start Notepad with "Run as administrator" (the question appears) | Ended within 50 ms of the question |
| 7 | Notepad as administrator in front: 5 presses. Then hold in a normal window and click on that Notepad | **Not known:** 0 or 5 holds. The last hold ends at the click |
| 8 | Choose the left Ctrl (`ctrl`). Press AltGr 5 times. Then F8 again (`f8`) | **Not known:** 0 is good, 5 means the repair from section 6 |
| 9 | Hold, and pull out the keyboard or its receiver. Put it back | Ended by the removal. The key works again |
| 10 | *To find out, nothing to pass.* Only with a wireless keyboard: hold, and switch the keyboard off | Closed after 30 s, or earlier. Shows what Windows does |

What is not certain without it: steps 3, 5, 7, 8 and 10. All others only confirm. The shortest useful version is 1, 4 to 8, about 4 minutes.

**The first run** (*measured*, 2026-12-27, one PC with Windows 11 and one keyboard, nearly 8 minutes, 55 holds). Nobody pressed Enter between the steps, so which press belongs to which step follows from the times.

- **All 55 holds were confirmed at once**, the shortest of 40 ms too. So the question right after the press does not come too early.
- Locking ended a hold twice. The question for administrator rights ended one, 25 ms after Windows said "up".
- **The keyboard was switched off during a hold: that ended it at once** (`KeyboardGone`). `GetAsyncKeyState` said "down" for another 7.5 s. With polling alone the microphone would have stayed open for that time.
- Windows agreed to stop at the end.
- **The reader missed presses that Windows knew.** Eleven times `GetAsyncKeyState` said that F8 was down, and there was no hold. For one of them that was probably right: it fits the step in which the key stays held until after unlocking.
- Five of these seemed to be the presses with Notepad as administrator in front. In the second run no "down" was seen with such a window in front, and after the first one the owner said that no press came in there. So these five were *probably* made in a normal window.

**The cause of the missed presses: Brmble looked too late at another window.** Windows tells the thread about that while the thread takes messages, and gives no message with it. The reader then went back to sleep without looking, so the question "is the key down?" was only asked when the next message came. That was the press. The key was down by then, it seemed to be an old one, and the rules kept the microphone closed until it was up. So **the first press after each change of window was lost**, unless another key was typed in between. Now it looks before it sleeps, and it hears the keys that wait before that.

- That the reader did this is shown by a test with a real event of Windows that only concerns its own process: before the repair the reader looked 300 ms after the change of window, together with the key.
- That this was the reason in the first run is *inferred*. That version did not write when another window came in front. The second run fits: with the repair no press was missed.

**The second run**, with the repair (*measured*, the same day, PC and keyboard, 3 minutes, 17 holds, all confirmed at once). This version writes each press that opens nothing, and what kind of window is in front.

| The owner did | What happened |
|---|---|
| Another window, and then one press. 11 times | **11 holds.** Every first press was heard |
| Locked, unlocked, and pressed once | 1 hold |
| Held the key in a normal window, and clicked on Notepad as administrator. 2 times | Both holds ended while the change of window was handled, because Windows said "up" at that moment. How long that took after the click was not measured |
| Had Notepad as administrator in front for 8 s. The step asks for 3 presses, but nobody noted whether they were made | Neither the reader nor `GetAsyncKeyState` saw a "down" |
| Chose the left Ctrl, and pressed AltGr 5 times in a normal window | 5 times "down" from `GetAsyncKeyState`, **no hold** |

- In the whole run no press opened nothing that the reader had heard.
- After the five presses of AltGr there are six more: three that the reader heard and three that only `GetAsyncKeyState` saw. That fits the left Ctrl and AltGr in turn (*inferred*).

**Not tried:** holding the key until after unlocking. A key that already repeats itself at the usual speed now stays closed, whatever Windows says then. In the first half second of a press that still depends on Windows, see "Known" in section 5.2. The program of this run still had the rule from before that. Also not tried: another keyboard, another layout, a wireless keyboard that goes out of reach.

### 8.4 The real test of a button

**Again only by the owner, who presses the buttons. No program sends any click or movement.** It is the same program, started with `--listen-to-my-mouse`. It asks for the mouse and never for the keyboard. It begins with the back button (`4`); `3` is the wheel button and `5` the forward button. It says nothing about movements or other buttons, also not how many there were. After each part it prints how much its thread worked. Enter begins the next part.

| # | The owner does | Expected |
|---|---|---|
| 1 | Another program in front. Press 20 times, some very short | 20 holds, all ended by the button |
| 2 | Hold for 10 s, move fast, turn the wheel, and click left and right meanwhile | 1 hold, about 10 s, confirmed |
| 3 | **In a game:** press 10 times. Then hold for 5 s, look around, shoot and turn the wheel | **Not known:** 11 holds that the button ended. If Brmble ended them after 50 ms, this game hides the button |
| 4 | Go to another window 10 times, and press once after each | **Not known:** 10 holds. Fewer means that Windows wrongly said "down" |
| 5 | Hold, and lock with Windows+L. Let go, unlock, and press once | Ended by the lock. Then 1 hold |
| 6 | Hold, and start Notepad with "Run as administrator" | Ended |
| 7 | Hold, and unplug the mouse or its receiver. With a wireless mouse also: hold, and switch it off | Unplugged: ended at once. Switched off: after 30 s at the latest |
| 8 | Only move the mouse, for 20 s | The work of the thread, with a real mouse |

**It has not been run yet**, so every row about a real mouse in this document is expected and not measured.

## 9. Decisions

By the owner, 2026-12-27:

| Question | Decision |
|---|---|
| How to hear the key | Raw Input. Brmble sees every key press and keeps nothing. No default key |
| Longest hold | It ends after 30 seconds of continuous silence. **No limit on the total time** |
| A sign that can be heard | Yes: a short sound when Brmble closes the microphone by itself, only for the user and never sent |
| Mouse buttons as talk key | Yes, and only for who chooses one. Brmble then gets every movement and click while it listens, and the choice says so. First planned for after the first version, and brought forward on 2026-12-28 |

Technical, after the review:

| Question | Decision |
|---|---|
| May the audio thread close the microphone by itself if the key thread is silent for 300 ms? | Yes. It is the only layer that does not trust the key thread |
| Programs with administrator rights in front | We accept that the key does not work there, and the settings say so. Look again when Brmble has an installer and a signature |
| Combinations of keys | No, single keys. Combinations would mean following other keys too |

The real test of the keys was done twice (section 8.3). The one of the buttons (section 8.4) is still to be done.

## Sources

Microsoft: [RAWINPUTDEVICE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawinputdevice), [RegisterRawInputDevices](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerrawinputdevices), [WM_INPUT](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-input), [WM_INPUT_DEVICE_CHANGE](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-input-device-change), [RAWKEYBOARD](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawkeyboard), [RAWMOUSE](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawmouse), [scan codes and repeats](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-keyboard-input), [GetAsyncKeyState](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getasynckeystate), [MapVirtualKey](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-mapvirtualkeyw), [events of windows and desktops](https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants), [session messages](https://learn.microsoft.com/en-us/windows/win32/termserv/wm-wtssession-change), [suspend messages](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registersuspendresumenotification), [low-level hooks](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc), [message-only windows](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features).

Mumble 1.5.939: [GlobalShortcut_win.cpp](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/GlobalShortcut_win.cpp), [GlobalShortcut.cpp](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/GlobalShortcut.cpp), [Settings.h](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/Settings.h), [MainWindow.cpp](https://github.com/mumble-voip/mumble/blob/v1.5.939/src/mumble/MainWindow.cpp). Read only: no code is taken over.

Old Brmble: `src/Brmble.Client/Services/Voice/Input/InputRouter.cs` and its issues #99, #497, #537 and #538.
