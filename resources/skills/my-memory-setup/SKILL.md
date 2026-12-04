---
name: my-memory-setup
description: Help the user discover and propose local conversation folders for My Memory when they ask to connect their AI conversation history.
---

# Connect conversation histories

Use the tools from the `my-memory-setup` MCP server. If they are unavailable, ask the user to open My Memory → 연결 → AI로 설정하기, review and apply the client settings, then restart the client or reconnect MCP. The host may need a new session to load this skill.

1. Call `memory_discover_sources` with no paths to search the approved startup roots for conversation stores. The app and this tool share bounded discovery. Inspect `roots`, `issues`, `incomplete`, and `work` as well as `candidates`; a limited or unreadable scope does not mean there are no records. Discovery reports paths, formats, and sample status without exposing transcript bodies. Only use narrower subdirectories within the startup roots, including returned child directories, to continue a partial search.
2. Show verified paths and their detected formats, and distinguish unsupported file candidates from connectable sources. Explain empty, unknown, mixed, unreadable, or limited results and ask for a narrower folder when appropriate. A CLI installation or an existing folder alone does not establish a supported record format. To expand beyond startup roots, have the user use My Memory's record search, explicitly enable additional app-data search or add a folder, add the chosen narrow folder to MCP scope, review/apply the installation preview, and reconnect this MCP server. A search inside the app alone does not widen this server's scope.
3. Call `memory_configure_source` with the verified candidate ID for each folder the user wants to connect. If an ID expires, discover again. A proposal is pending until the user confirms it under My Memory → 연결 → 연결 요청. A connected request means the source has been registered. Check collection status in the app.
4. Use `memory_source_request_status` with the request ID to check a proposal after the user acts. Respect rejection and report failed requests. The separate `my-memory` MCP server is for querying the archive.

Keep discovery inside the approved startup roots. Do not read credentials, authentication files, client configuration, or raw transcripts during setup. Do not run shell commands to search the filesystem or edit client configuration. If scope or connectivity changes, have the user review the changes in My Memory and reconnect the host.
