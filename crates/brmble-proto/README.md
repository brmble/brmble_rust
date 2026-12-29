# brmble-proto

The Mumble protocol without I/O. The crate opens no socket, reads no clock and starts no thread: bytes, events and the time go in; bytes, events and the next wanted call come out.

| Module | Content |
|---|---|
| `Session` (crate root) | One client of one server, across all its connections: login, UDP or tunnel, mute state, reconnecting |
| `control` | TCP frames and Mumble's protobuf messages, with an incremental decoder |
| `packet` | UDP packets behind the trait `PacketFormat`: `Protobuf` since 1.5, `Legacy` before that |
| `crypt` | OCB2-AES128 |
| `copies` | When so much gets lost on the way to the server that copies of older packets help. `Session::needs_copies` says it. [Why it is done so](../brmble-testkit/compare/README.md#the-switch-in-the-client) |
| `text` | Plain text from the HTML of a message, and the other way. No HTML gets any further than this |
| `bandwidth` | Encoder settings that fit the limit of the server |

## Driving a session

1. Call a method for everything that happens: `on_tcp`, `on_udp`, `on_connected`, `on_connection_lost`, `send_voice`, `set_self_mute`, ...
2. Then handle `poll_output()` until it returns `None`: `Connect`, `Close`, `Tcp`, `TunnelVoice`, `Udp`, `Event`.
3. Call `on_timeout(now)` at `next_timeout()`.

All calls take the same clock, a `Duration` since any start. What the caller must take care of:

- **Certificate:** pass the SHA-256 of the server certificate to `on_connected` before writing anything. Store the one from `Event::CertificatePinned`.
- **`Connect` means a new UDP socket as well.** The server links a session to a UDP address only once.
- **`Close` before `Connect`:** nothing from the old sockets may reach the session after `Close`.
- **Lost connection:** first pass on all bytes that were received. The last message can be a kick, after which there must be no reconnect.
- **UDP:** pass on only datagrams from the address and port of the server. Send from the IP address that TCP uses, because the server looks for the sender among the users with that address.
- **Mute:** drop our own voice that still waits somewhere, also a `TunnelVoice` that is not written yet. The session only stops what comes after `set_self_mute` and `set_self_deaf`.
- **Speech:** when the push-to-talk key goes up, send one more packet with `last = true`. The packet needs real audio; Mumble ignores an empty one. Listen to `Event::BandwidthLimit` and use `AudioFormat::quickest_within`; `within` is Mumble's own rule.

## Text messages

`Session::send_text` queues plain text for a channel or a user, and `Event::Text` brings what others write, already as plain text.

- **Text never gets in the way of a mute.** The server allows about one message a second after a burst of five, silently drops the rest, and counts text, mute and change of channel together. A text only leaves when all our places are free. A change that waits has none, so it goes first, and three more fit right after the text. `text_never_delays_a_mute`, `mute_leaves_at_once_among_texts` and `limiter::server_never_limits_us` check this against the method of the server.
- **Few can wait:** 8 texts, each at most 15 seconds and 8 KB. Then `Event::TextNotSent` says why. `Event::TextSent` means that a text left; the server confirms nothing.
- **It reaches only whom it was for.** When the user leaves or the channel is removed, a text that waits for it is dropped at once: the server can give the same number to somebody else.
- **Somebody unknown is not the server.** `TextFrom::Unknown` is an author whom the server does not show us, for example because he left just before.
- **What comes in is limited before it is decoded.** A `TextMessage` above 256 KB is skipped and gives `Event::TextMissed`. At most 16 KB of plain text comes out, without control characters and without characters that turn the direction of text. Pictures are only counted.
- **A line break is `<br/>` and a line break.** Mumble needs the tag; the Brmble server takes tags out and keeps the other one.
- **`Debug` shows no text**, so it does not get into a log by accident.

## Connection checklist

The items are those of [section 3.4](../../docs/research/01-existing-brmble.md#34-connection-checklist-for-the-rust-client). Tests are in `tests/session/`, which plays network and server from a model of Mumble 1.5.939, or next to the code.

| Item | Tests |
|---|---|
| Limits | `limits_header_of_2_gb_closes_the_connection`, `limits_truncated_frame_does_nothing`, `limits_bad_voice_is_dropped_and_counted`, `limits_broken_crypt_setup_closes_the_connection`; `control`: `huge_length_is_refused_without_allocating`, `memory_follows_the_received_bytes`, `oversized_tunnel_and_unused_types_are_skipped`, `oversized_text_is_skipped`, `any_split_gives_the_same_frames`; `memory`: `limits_memory_stays_close_to_the_size_of_the_frame`; `legacy`: `truncated_and_inconsistent_voice_is_refused` |
| 1 Certificate | `item_01_nothing_is_sent_to_another_certificate`, `item_01_first_certificate_is_pinned` |
| 2 Version and login | `item_02_login_starts_with_version_1_4_and_credentials` |
| 3 Login messages | `item_03_encryption_and_codec_may_come_last`, `item_03_login_without_our_own_user_closes_the_connection`, `item_03_login_that_never_ends_times_out`, `item_03_server_without_opus_is_final` |
| 4 Reject | `item_04_wrong_password_leads_to_one_attempt`, `item_04_reject_ends_reconnecting`, `item_04_unknown_reject_is_final`, `item_04_full_server_gets_five_attempts_while_reconnecting` |
| 5 Pings | `item_05_pings_over_both_ways_every_five_seconds`, `item_05_pings_are_faster_during_a_conversation`, `item_05_silent_server_times_out` |
| 6 UDP or tunnel | `item_06_tunnel_until_udp_is_proven`, `item_06_voice_over_udp_also_proves_it`, `item_06_udp_proven_late_by_voice_can_still_die`, `item_06_dead_udp_is_noticed_after_three_missed_pings`, `item_06_a_conversation_loses_at_most_four_seconds`, `item_06_single_lost_ping_changes_nothing`, `item_06_late_echo_does_not_bring_udp_back`, `item_06_udp_is_back_soon_after_an_outage_with_voice`, `item_06_silent_listener_changes_the_way_of_the_server`, `item_06_voice_leaves_the_tunnel_within_a_second_after_the_login`, `item_06_server_that_stays_on_the_tunnel_is_told_again` |
| 7 UDP address | `item_07_new_port_for_a_talker`, `item_07_new_port_for_a_silent_listener`, `item_07_no_second_reconnect_when_udp_stays_blocked`, `item_07_no_reconnect_when_udp_never_worked`, `item_07_second_reconnect_needs_ten_good_minutes` |
| 8 Resync | `item_08_invalid_datagrams_cause_few_requests_and_no_silence`, `item_08_lost_nonce_is_repaired`, `item_08_server_gets_our_nonce`, `item_08_one_good_packet_resets_the_count`, `item_08_nonces_and_keys_of_the_wrong_length_are_ignored` |
| 9 Mute and channel | `item_09_muted_user_stays_silent_after_a_reconnect`, `item_09_changes_while_offline_count`, `item_09_deaf_user_hears_nothing_from_a_slow_server`, `item_09_voice_waits_for_the_old_channel`, `item_09_no_voice_in_the_wrong_channel`, `item_09_follows_a_move_by_an_administrator`, `item_09_push_to_talk_follows_the_key_after_a_reconnect`, `item_09_server_mute_and_suppress_silence_us`, `item_09_mute_and_channel_are_separate_messages` |
| 10 Voice packets | `item_10_sequence_and_end_of_an_utterance`, `item_10_every_packet_reaches_the_server`, `item_10_packets_that_cannot_be_right_are_refused` |
| 11 Bandwidth | `item_11_bandwidth_limit_comes_from_the_server`; `bandwidth`: `follows_mumble`, `server_never_drops_what_fits` |
| 12 Rate limit | `item_12_rapid_changes_end_in_the_final_state`, `item_12_changes_that_cancel_out_send_nothing`, `item_12_lost_change_is_sent_again`, `text_never_delays_a_mute`, `a_waiting_change_goes_before_text`; `limiter`: `server_never_limits_us` |
| 13 Permission denied | `item_13_refusal_changes_nothing` |
| 14 Kick and ban | `item_14_kick_and_ban_are_final`, `item_14_others_may_leave` |
| 15 Login elsewhere | `item_15_login_elsewhere_is_final` |
| 16 Network loss | `item_16_reconnects_with_growing_pauses_until_cancelled`, `item_16_a_failed_first_attempt_is_only_reported`, `item_16_connections_that_keep_breaking_slow_us_down`, `item_16_at_most_six_automatic_attempts_in_two_minutes`, `item_16_restoring_udp_waits_for_the_limit`, `item_16_limit_holds_for_any_trouble`, `item_16_connect_skips_the_pause` |
| Everything at once | `session_survives_everything`: random messages, datagrams, outages and user actions |

What needs sockets is tested in `brmble-client`, in `tests/fake_server.rs` against a small server of our own, and in `tests/real_server.rs` against the official one:

| Item | Tests in `fake_server.rs` | Also with server 1.5.939 |
|---|---|---|
| Limits | `limits_a_server_that_stops_reading_is_left`, `events_that_are_not_read_slow_the_server_down`, `limits_a_flood_of_text_disturbs_nobody` | |
| 1 Name lookup, client certificate | `item_01_looks_up_the_name_and_shows_our_certificate`, `item_01_problems_with_the_first_connection_are_named` | Login in every test |
| 1 Nothing leaves after the handshake | `item_01_another_certificate_gets_nothing`, `item_01_a_stolen_certificate_gets_nothing` | |
| 4 One attempt after a wrong password | `item_04_a_wrong_password_is_final` | `wrong_password` |
| 5 UDP on the port of TCP | `voice_goes_both_ways_over_udp` | The test of the same name |
| 6 Tunnel | `item_06_voice_goes_both_ways_without_udp`, `item_06_voice_gets_back_to_udp_when_tcp_was_late` | `voice_goes_both_ways_without_udp` |
| 7 New source port, `Close` before `Connect` on the wire | `item_07_survives_a_new_udp_port` | `survives_a_new_port` |
| 8 Datagrams from other addresses | `item_08_datagrams_from_other_addresses_are_ignored` | |
| 9 No voice of a muted or deaf user after a reconnect | `item_09_muted_user_stays_silent_after_a_reconnect`, `item_09_deaf_user_stays_silent_after_a_reconnect` | `muted_user_stays_silent_after_a_reconnect`, `deaf_user_stays_silent_after_a_reconnect` |
| 9 No voice once muting returned | `item_09_nothing_leaves_once_muting_returned`; next to the code: `muting_counts_before_the_command_is_read`, `voice_that_waits_when_the_user_mutes_is_not_written` | |
| 10 The last packet before leaving | next to the code: `voice_from_before_the_end_still_leaves` | |
| 11 Bandwidth limit | | `a_login_elsewhere_ends_the_first_session` |
| 12 Text and mute share the limit of the server | `text_goes_both_ways` | The test of the same name |
| 14, 15 Last message before the connection closes | `item_14_a_kick_right_before_the_end_is_seen` | `a_login_elsewhere_ends_the_first_session` |
| 16 Network loss | `item_16_reconnects_after_the_network_was_gone` | `reconnects_after_the_network_was_gone` |

The tests with the official server need Docker and run only when asked for: `cargo test -p brmble-client --test real_server -- --ignored`. The workflow `server-compat.yml` runs them every night with the newest server.

**The official client** is tested with `crates/brmble-testkit/official/check.sh`: voice in both directions, and a muted user of ours who loses the network. Its last part makes a screenshot that a person has to look at. Last run on 2026-12-26 with clients 1.5.857 and 1.5.939: all tones arrived in both directions, and client 1.5.857 showed the user as muted after the reconnect.

## Choices the plan leaves open

- **Text is bytes.** Mumble's server relays text without checking it, and `prost` refuses a message with invalid UTF-8. `build.rs` therefore turns `string` into `bytes`; otherwise one user could disconnect all others.
- **Only the messages we use are decoded**, and without their lists. A list of empty entries takes over 100 times its size in memory; an 8 MB frame would become 1 GB. Add a message or list to `build.rs` when something needs it, with a limit.
- **One reconnect for UDP becomes available again** after UDP worked for 10 minutes, or when the user connects. A router that drops its table once a day would otherwise leave a long session on the tunnel.
- **We announce 1.5.0, and the server decides the format of voice.** A server of 1.5 or later then uses the protobuf format in both directions, an older one the old format. The session learns the version before anything else and again with every connection. `item_02`, `format_follows_the_version_of_the_server` and the property tests in `packet/protobuf.rs`, which compare with what `prost` makes of the official `MumbleUDP.proto`, cover this.
- **The new format does nothing for the sound.** With packets of 10 ms and 72 kb/s, one to the server gets 4 bytes longer and one from it 5, so 3 to 4 kb/s for each talker [computed]. It has room for what Mumble adds later. We read past the position of a speaker, the volume for somebody who listens to a channel from outside, and any field we do not know.
- **No fuzz targets.** `cargo fuzz` needs a nightly compiler. Property tests cover all decoders of network input and the session.
- **Two differences from `CryptStateOCB2`:** its replay history starts with zeros and so refuses some late packets that were never seen, and its loss counter keeps one packet that came late. Neither changes what is sent.

`proto/Mumble.proto`, `proto/MumbleUDP.proto` and the ported parts come from Mumble 1.5.939, see [LICENSE-mumble.txt](LICENSE-mumble.txt).
