"""Write a mumble_settings.json: mkcfg.py OUT SOURCE SINK [json overrides]"""

import json
import sys

out, src, sink = sys.argv[1:4]
over = json.loads(sys.argv[4]) if len(sys.argv) > 4 else {}
cfg = {
    "settings_version": 1,
    "mumble_has_quit_normally": True,
    "misc": {"audio_wizard_has_been_shown": True, "viewed_server_ping_consent_message": True},
    "audio": {
        "transmit_mode": "Continuous",
        "input_system": "PulseAudio",
        "output_system": "PulseAudio",
        "transmit_cue_when_ptt": False,
        "play_mute_cue": False,
        "notification_volume": 0.0,
        "cue_volume": 0.0,
        "echo_cancel_mode": "Disabled",
    },
    "audio_backend": {"pulseaudio_input": src, "pulseaudio_output": sink},
    # Mumble ignores a group or key that it does not know, without a word. These names come from
    # src/mumble/SettingsMacros.h and SettingsKeys.h of 1.5.939; tests/test_rules.py holds the list.
    "update": {"check_for_updates": False, "check_for_plugin_updates": False, "auto_update_plugins": False},
    "tts": {"enable_tts": False},
    "ui": {"send_usage_statistics": False},
}
for group, values in over.items():
    cfg.setdefault(group, {}).update(values)
json.dump(cfg, open(out, "w"), indent=1)
