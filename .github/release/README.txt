Brmble, test version
====================

Brmble is a program to talk with others on a Mumble server.
This is an early test version for Windows 10 and 11, 64-bit. Expect that things go wrong.

Start
-----

1. Unzip everything into a new folder, and start Brmble.exe. There is no installer, and no automatic update.
2. Windows can say "Windows protected your PC", because the program is not signed. Click "More info", then "Run anyway".
   Do that only if the file comes from https://github.com/brmble/brmble_rust/releases
   If there is no such button, do not switch off your protection. Then this test is not for that PC.
3. You need a Mumble server. Ask its owner for the address, the port, and the password if there is one.
   Fill in the address, your name and the password. A port other than 64738 goes behind the address:
   voice.example.com:1234
   Check the address: the first time, Brmble trusts whatever server answers, and sends it the password.
   If Brmble says later that the server shows another certificate, ask its owner before you accept that.

Others hear you as soon as you are connected and speak. In the settings you can choose to hold a key instead.
"Mute" stops the sending. The microphone stays in use until you leave, also while you are muted.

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
- The talk key also works while another program is in front. There is none at first: click "While you hold a key" in the
  settings, then "Choose a key", and press it. The program in front gets that key too, so a letter is also typed there.
- If you hold the key and say nothing for 30 seconds, Brmble stops sending. You hear a short sound, others do not.
  Let go and press again.
- Connect again by itself after the connection was lost.

What does not work yet
----------------------

- The talk key while a program with administrator rights is in front, for example a game that was started that way.
  Sending while you speak works there too.
- A mouse button as talk key, or two keys together.
- Chat, screen share, and everything else of the old Brmble that is not in the list above.
- Removing noise or echo, and setting your volume by itself. Use a headset, or others can hear themselves.
- It was tested with few devices. A Bluetooth headset sounds worse while its microphone is in use.

Your data
---------

Brmble keeps your settings, your account and your passwords in this folder: %LocalAppData%\Brmble Voice
Windows encrypts the account and the passwords there. The list of servers and names can be read by everybody on your PC
who can open that folder.

To hear your talk key while another program is in front, Brmble gets every key you press during a call. It only checks
whether it is your talk key. Other keys are never stored or sent. While you are muted or deafened it does not listen.
If you choose no talk key, this does not happen.

To remove Brmble, close it, and delete that folder and the folder with Brmble.exe. The account in it is then gone, and
servers do not know you any more, but what a server keeps about you stays there.

Report a problem
----------------

Make an issue on https://github.com/brmble/brmble_rust/issues
Everybody can read it. Write in it:

- the version: scroll down in the settings, it is the last line
- your version of Windows, and which microphone and loudspeaker or headset you use
- what you did, what happened, and what you expected

Leave out addresses of servers, passwords, names of other people, and recordings.
Look at a picture of the window before you post it, because it shows the server and everybody on it.

Licence
-------

Brmble is under the Apache License 2.0, see LICENSE.
THIRD-PARTY-NOTICES.md and the folder "licences" are about the work of others in it.
