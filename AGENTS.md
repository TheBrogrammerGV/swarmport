# Working on SwarmPort

Read README.md and the relevant decisions in docs/architecture before changing behavior. Keep domain rules independent of transport and storage. Use the same control API for CLI and MCP actions.

Test session isolation, permission failures and cleanup alongside successful operations. Use temporary directories and ephemeral ports for integration tests. Keep credentials out of logs and fixtures. Record the workload and baseline for performance claims.

Run the workspace checks in README.md and report any skipped checks. Update the relevant documentation when contracts change.
