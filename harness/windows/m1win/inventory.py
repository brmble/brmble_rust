"""Print every audio endpoint with its state, format and engine periods. Read-only: opens no stream.

The output holds device names and ids of this PC. Do not commit it.
"""

from __future__ import annotations

from . import coreaudio as ca


def _frames(endpoint: ca.Endpoint) -> str:
    if not endpoint.engine_frames:
        return "-"
    default, _, minimum, maximum = endpoint.engine_frames
    return f"{minimum}-{maximum}, default {default}, now {endpoint.current_frames}"


def main() -> None:
    ca.initialise_com()
    defaults = ca.default_devices()
    for endpoint in sorted(ca.inventory(), key=lambda e: (e.flow, not e.active, e.name)):
        roles = [key.split("/")[1] for key, value in defaults.items() if value == endpoint.id]
        print(f"[{ca.FLOW_NAMES[endpoint.flow]}] {endpoint.name}  ({endpoint.state})")
        print(f"    id        {endpoint.id}")
        print(f"    adapter   {endpoint.adapter}   default for: {', '.join(roles) or '-'}")
        if endpoint.active:
            print(f"    device    {endpoint.device_format}   mix {endpoint.mix_format}")
            print(
                f"    period    default {endpoint.default_period_ms:g} ms, "
                f"minimum {endpoint.minimum_period_ms:g} ms, "
                f"shared-mode frames {_frames(endpoint)}"
            )
            try:
                users = ", ".join(f"{pid}:{state}" for pid, state in ca.sessions(endpoint.id)) or "-"
            except Exception as error:  # noqa: BLE001 - informative only
                users = f"unavailable ({error})"
            print(f"    volume    {endpoint.volume}  muted {endpoint.muted}   sessions (pid:state) {users}")


if __name__ == "__main__":
    main()
