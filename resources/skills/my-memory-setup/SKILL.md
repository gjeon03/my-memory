---
name: my-memory-setup
description: Help the user discover and propose local conversation folders for My Memory when they ask to connect their AI conversation history.
---

# Connect conversation histories

Use the tools from the `my-memory-setup` MCP server. If they are unavailable, ask the user to open My Memory → 연결 → AI로 설정하기, review and apply the client settings, then restart the client or reconnect MCP. The host may need a new session to load this skill.

1. Call `memory_discover_sources` with no paths to check the approved startup roots. Discovery is bounded and reports paths, formats, and sample status without exposing the transcript bodies. Only use narrower subdirectories within those roots, including the returned child directories. Ask the user to add another approved root in My Memory if necessary.
2. Show the user the verified paths and their detected formats. Explain empty, unknown, mixed, unreadable, or limited results and ask for a narrower folder when appropriate. A CLI installation or an existing folder alone does not establish a supported record format.
3. Call `memory_configure_source` with the verified candidate ID for each folder the user wants to connect. If an ID expires, discover again. A proposal is pending until the user confirms it under My Memory → 연결 → 연결 요청. A connected request means the source has been registered. Check collection status in the app.
4. Use `memory_source_request_status` with the request ID to check a proposal after the user acts. Respect rejection and report failed requests. The separate `my-memory` MCP server is for querying the archive.

Keep discovery inside the approved startup roots. Do not read credentials, authentication files, client configuration, or raw transcripts during setup. Do not run shell commands to search the filesystem or edit client configuration. If scope or connectivity changes, have the user review the changes in My Memory and reconnect the host.
