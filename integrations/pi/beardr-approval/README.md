# beardr-approval

pi extension that asks before configured tools run and lets the beardr gateway answer the
prompt for a pane. The extension owns each request's id and lifetime; the gateway only forwards
a decision, and it applies only while that exact request is still waiting. A decision must
carry the request's review token, which the extension hands out only together with the complete,
unaltered command or tool input (`describe`), and only when that fits in one 4,096-byte socket
reply. Anything longer can be answered only in the terminal. Update this extension before the
gateway and the app.

See `docs/approval.ko.md` for the protocol, environment variables and manual install steps.
Nothing here installs itself.

    npm test    # node --test test/
