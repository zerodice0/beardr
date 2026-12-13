# beardr-approval

pi extension that asks before configured tools run and lets the beardr gateway answer the
prompt for a pane. The extension owns each request's id and lifetime; the gateway only forwards
a decision, and it applies only while that exact request is still waiting.

See `docs/approval.ko.md` for the protocol, environment variables and manual install steps.
Nothing here installs itself.

    npm test    # node --test test/
