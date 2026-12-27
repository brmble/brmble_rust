"""Whose fault is it? This decides if a run is repeated, by the same rule for every client.

Everything a client does is its result: that it is slow, but also that it crashes, does not connect, sends
its voice over TCP or stops for a moment. Repeating such a run would hide exactly the faults that differ
between two clients. Only the PC, the server and the measurement itself are a reason to repeat. Something has
to show that it was one of those. In doubt it was the client.
"""

from __future__ import annotations


class Invalid(RuntimeError):
    """The PC, the server or the measurement spoiled the run. Only this allows a repeat."""


class ClientFailed(RuntimeError):
    """A client spoiled the run. That is a result: it counts, and is never repeated."""
