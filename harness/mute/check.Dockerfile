# Where the packets are made again: the image in which the talker ran, with the packages of the harness on top. The cosine
# of another system can be one bit different, and then a packet is another one. IMAGE is what run.json names.
ARG IMAGE
FROM ghcr.io/astral-sh/uv:0.12.23 AS uv
FROM ${IMAGE}
COPY --from=uv /uv /usr/local/bin/uv
WORKDIR /harness
ENV UV_PROJECT_ENVIRONMENT=/venv UV_PYTHON_INSTALL_DIR=/python PYTHONPATH=/harness/src PYTHONDONTWRITEBYTECODE=1
COPY pyproject.toml uv.lock ./
RUN uv sync --locked --no-install-project --no-cache
ENTRYPOINT ["/venv/bin/python", "-m", "brmble_harness.cli"]
