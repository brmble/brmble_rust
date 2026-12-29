# brmble-chat

The chat of a Brmble server, without I/O. `Chat` says which request to send now, takes the answer, and keeps the messages and what is not read yet. It opens no socket, reads no clock and starts no thread, so a test can let anything happen in any order. Nothing uses it yet.

## What it holds on to

- **Nothing of the chat goes to the disk.** Older messages come from the server each time.
- **What is new is known after a restart too.** The server keeps the position up to which somebody read, and the old client uses the same one. The first start of an account without a position counts everything that is there as read.
- **It never sends a position that is older than one it knows.** With an older one, everything after it would be new again in all clients. If one of ours was on its way while another client went further, the chat notices that and sends the newer one again.
- **A number can have a plus.** If the position is not among the last hundred or so events, the count is a lower limit and `more` is set. It does not search without end.
- **A channel without a yes of the server is not there.** Nothing of it is asked for, kept, counted or shown, and all of it goes when the yes goes.
- **A message only goes where it was written.** It belongs to one account and one room. If one of them is another one by now, it stays here and says so, and "send again" does not change that.
- **A number is only exact when nothing is missing.** An empty page, or one that leads nowhere, is not the start of the room.
- **A message is sent again as the same message.** The server recognises it by its transaction, so a lost answer does not make two of it.

## What the real server does

Seen with the [probe](../brmble-testkit/brmble-server/probe.py), and this crate counts on none of the opposite:

- `/sync` gives at most ten messages of a room, whatever the request says. The rest comes from `/messages`.
- It ignores the filter for rooms and for types, so an answer also has rooms that nobody asked for.
- One channel that does not exist spoils the answer about the rights in all others. The chat then asks for each half apart.

## Tests

- `tests/recorded.rs`: the recorded answers of the real server.
- `tests/imagined.rs`: an imagined server and random steps, with answers that are late, lost or in another order, other clients that read and write, and restarts. At the end the number of new messages has to be right.
- `tests/hostile.rs`: answers with anything in them.

`PROPTEST_CASES=20000 cargo test --release -p brmble-chat` tries more of them than CI does.
