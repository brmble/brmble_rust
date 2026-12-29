# The rig with a third channel for clicks. RIG is the image of harness/rig, which this changes nothing of: other
# recordings name that image, so they would no longer count if it did.
ARG RIG
FROM ${RIG}
COPY run.sh pulse.sh /mute/
RUN chmod +x /mute/run.sh
ENTRYPOINT ["/mute/run.sh"]
