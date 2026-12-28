# What the test of the container needs besides the server and the client. See test.sh.
FROM alpine:3.23@sha256:469c9ea410b9215eaee7976ba6c0639039b444be8e5d638f7abbada189971eb2
RUN apk add --no-cache nftables python3
COPY . /test
