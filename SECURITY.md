# SwarmPort security

SwarmPort is an early development build. Use the latest main branch on macOS or Linux with trusted local projects.

## Reporting an issue

Use [GitHub private vulnerability reporting](https://github.com/TheBrogrammerGV/swarmport/security/advisories/new) if available. If the form is unavailable, contact the maintainer privately or open an issue asking for a private channel without describing the vulnerability. Include the revision, operating system, impact and a minimal reproduction in the private report. Remove credentials, private source code and local paths.

## Trust boundaries

- The daemon trusts processes running under your OS account. They can launch commands as you. A session separates routing and process ownership. It does not sandbox code or protect files from other same-user processes.
- Keep the control socket in a private directory. Never run the daemon with elevated privileges or expose the socket to a network.
- Treat proxy tokens as credentials. Keep them out of logs and issue reports. Rotate a token by issuing a new one. A base grant shares every service in that base session.
- Only bind trusted worktrees. A child can modify files and access resources available to your account. Review any code an agent proposes to run.
- Loopback HTTP uses plaintext. Dynamic port allocation has a handoff race. Verify upstream identity before sending sensitive data.
