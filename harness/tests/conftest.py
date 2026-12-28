import pytest

from brmble_harness import packets


@pytest.fixture(autouse=True)
def few_starts(request, monkeypatch):
    """The search tries about eight million starts before it says that it found none, and that takes minutes. A test of
    something else, with sound that has no start at all, does not need those."""
    if not request.node.get_closest_marker("every_start"):
        monkeypatch.setattr(packets, "MOST", 100_000)
