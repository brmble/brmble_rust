Brmble, test version
====================

Brmble is a program to talk with others on a Mumble server.
This is an early test version for Windows 10 and 11, 64-bit. Expect that things go wrong.

Start
-----

1. New: start Brmble-Setup.exe and click "Install". Brmble opens, and is in the start menu as "Brmble Voice". It needs
   no administrator. Or without an installer: unzip the zip into a new folder, and start Brmble.exe there.
   Did you use the zip before? Your settings stay, and you can delete the old folder.
2. Windows can say "Windows protected your PC", because neither is signed. Click "More info", then "Run anyway".
   Do that only if the file comes from https://github.com/brmble/brmble_rust/releases
   If there is no such button, do not switch off your protection. Then this test is not for that PC.
3. You need a Mumble server. Ask its owner for the address, the port, and the password if there is one.
   Fill in the address, your name and the password. A port other than 64738 goes behind the address:
   voice.example.com:1234
   Check the address: the first time, Brmble trusts whatever server answers, and sends it the password.
   If Brmble says later that the server shows another certificate, ask its owner before you accept that.

Others hear you as soon as you are connected and speak. In the settings you can choose to hold a key instead.
"Mute" stops the sending. The microphone stays in use until you leave, also while you are muted.

New versions
------------

New: Brmble says when there is a new version, and gets it if you click "Update". This began after test.34. Do you have
that one or an older one? Then it never says anything, and you download this version by hand, as before.

- At its start and every 3 hours, Brmble asks GitHub which versions there are. GitHub then sees your network address,
  as with every page that you open there. Brmble sends nothing else about you. Windows can also ask the company that
  made GitHub's certificate whether that is still good, and then they see your address too.
  To switch this off: "New versions of Brmble" in the settings. Brmble remembers that and then asks nothing at all. The
  very first time, it has asked before you get there.
- By itself, Brmble only gets the list of versions and a small signed file about the newest one, also during a call. The
  new version itself is not downloaded before you click "Update", and nothing is replaced before you click "Restart".
  During a call you cannot click that. If you connect during the download, it stops.
- Brmble only takes a file that we signed.
- If you have two copies of Brmble in one folder, update only one of them at a time.
- If the new version does not start, the old one comes back by itself and says so.
- Did the PC lose its power in the middle, and Brmble.exe is gone or does not start? Then look in the folder
  "Brmble update" next to it. The version from before is there as old.exe. Delete Brmble.exe if there is one, move
  old.exe to its place, and give it the name Brmble.exe. If there is no such file, download Brmble again. Your settings
  are in another folder and stay. If you installed Brmble, starting Brmble-Setup.exe again repairs all this.

If you already use the old Brmble or Mumble on that server
----------------------------------------------------------

- Take a new name for this test. If Brmble asks about your old account, click "Start as somebody new".
- Did you take it along before? Then you are still that account, also under a new name. Close Brmble, delete the folder
  %LocalAppData%\Brmble Voice, start Brmble again, and click "Start as somebody new".
- As somebody new you do not have the rights of your old account.
- Your old name can be registered there. The server then refuses it, and Brmble says that the password is wrong.
- With one account in both programs, the server throws out the one that was there first.

What works
----------

- See the channels and who is in them. A double click on a channel brings you there.
- Talk and listen, and see who speaks.
- Mute, deafen and leave.
- Make one person louder, softer or silent, only for you.
- Choose the microphone and the loudspeaker in the settings.
- Send while you speak, or while you hold a talk key or the button in the window. The settings have that choice.
- The talk key also works while another program is in front. There is none at first: click "While you hold a key or
  mouse button" in the settings, then "Choose a key", and press it. If you have one already, click "Change". The program
  in front gets that key too, so a letter is also typed there.
- New, and not tried with a real mouse yet: the wheel button or one of the two side buttons, back and forward, can be
  the talk key too. Choose it in the same way, and press it beside that line. The program in front gets the click too.
  A game can hide the button from Brmble. If it does not work in your game, please report that, with the name of the
  game. Other buttons of a mouse do not work.
- If you hold the key and say nothing for 30 seconds, Brmble stops sending. You hear a short sound, others do not.
  Let go and press again.
- New: make steady noise softer for others, such as that of a fan. It is off at first: "Steady noise" in the settings.
  Clicks of keys and buttons stay.
- Connect again by itself after the connection was lost.
- Chat in the channel where you are. Click "Chat" above the list of people. People with the old Brmble or with
  Mumble in that channel can read it, and you read what they write.
- New, on a Brmble server: older messages. Scroll up in the chat and they come, back to the start of the channel. They
  are also there after you were away, or closed Brmble.
- New, on a Brmble server: what is new in every channel. A number beside a channel says how many messages you did not
  read yet, also from while you were away, and the title of the window counts all of them. Click the number to read
  them. You stay in your own channel, so nobody there notices. The first new one is under a line "New".
  A message counts as read once you saw the end of that chat, with Brmble in front.
  A message that was not sent says why, and you can send it again or change it.
  New: select text in the chat with the mouse and copy it with Ctrl+C, also over several messages. Two clicks take a
  word, three the whole message, and Ctrl+A everything that is loaded. A right click gives "Copy".
  If your talk key is a letter or another key that types, it does not send your voice while you write in Brmble.

What does not work yet
----------------------

- The talk key while a program with administrator rights is in front, for example a game that was started that way.
  Sending while you speak works there too.
- Two keys together as talk key.
- Older messages on a server without Brmble. There the chat shows only what is written while you are connected and in
  that channel. After you leave the server or close Brmble it is empty, and Brmble cannot tell what you missed.
- The old Brmble may go on showing a message as new that you read in this one, until you open that channel there.
- Starting a private message. You can answer one: click "Answer" below it. Only that person gets what you write, until
  you click "Write to" with the name of the channel. You cannot answer somebody who left or has no certificate.
  Private messages from people with the old Brmble can be missing, above all if you took your old account along.
- Pictures and other files. When somebody sends one, the chat only says so, with the name of the file behind it.
- Answers to one message, and changing or deleting what you sent. A message has one line.
- Screen share, and everything else of the old Brmble that is not in the list above.
- Removing echo. Use a headset, or others can hear themselves.
- Setting your volume by itself, as Mumble does. So others can hear you softer than in Mumble.
- It was tested with few devices. A Bluetooth headset sounds worse while its microphone is in use.

Your data
---------

Brmble keeps your settings, your account and your passwords in this folder: %LocalAppData%\Brmble Voice
Windows encrypts the account and the passwords there. The list of servers and names can be read by everybody on your PC
who can open that folder.
Brmble does not write messages of the chat to your disk. A Brmble server keeps them, and also what you read.

To hear your talk key while another program is in front, Brmble gets every key you press during a call. It only checks
whether it is your talk key. Other keys are never stored or sent. While you are muted or deafened it does not listen.
With a button of the mouse as talk key, it gets every movement and click of your mouse instead, and no keys.
If you have no talk key, Brmble gets nothing of this while another program is in front.
While you choose a key or a button, for 10 seconds at most, it gets both the keyboard and the mouse, but only in its own
window. That is so without a call and while you are muted too. It keeps only your choice.

To remove Brmble, close it, open "Installed apps" in the settings of Windows, and remove "Brmble Voice" there. It asks
whether your servers, settings and account may go too. If you say no, they stay. With the zip, delete the folder with
Brmble.exe, and the folder above if you want that too. Without that folder your account is gone, and servers do not know
you any more, but what a server keeps about you stays there. The old Brmble is another program, and stays.

Report a problem
----------------

Make an issue on https://github.com/brmble/brmble_rust/issues
Everybody can read it. Write in it:

- the version: scroll down in the settings, it is the last line
- your version of Windows, and which microphone and loudspeaker or headset you use
- what you did, what happened, and what you expected

Leave out addresses of servers, passwords, names of other people, messages of the chat, and recordings.
Look at a picture of the window before you post it, because it shows the server, everybody on it, and the chat.

Licence
-------

Brmble is under the Apache License 2.0, see LICENSE.
THIRD-PARTY-NOTICES.md and the folder "licences" are about the work of others in it.
