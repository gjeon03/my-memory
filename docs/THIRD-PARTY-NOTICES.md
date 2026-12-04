# Third-party notices

## MCP Rust SDK

The MCP executable uses the official `rmcp` 3.12.0 crate, from modelcontextprotocol/rust-sdk revision `e81f92432dd8411ee5f021707e998c4a08e68b12`. The crate manifest declares Apache-2.0. Its LICENSE also retains MIT terms for contributions whose authors have not consented to relicensing. The complete upstream transition notice and terms are included at the application's `Contents/Resources/licenses/rmcp-3.12.0-LICENSE.txt` and the source repository's `docs/licenses/rmcp-3.12.0-LICENSE.txt`.

- [Pinned upstream source](https://github.com/modelcontextprotocol/rust-sdk/tree/e81f92432dd8411ee5f021707e998c4a08e68b12)
- [Upstream license at the pinned revision](https://github.com/modelcontextprotocol/rust-sdk/blob/e81f92432dd8411ee5f021707e998c4a08e68b12/LICENSE)
- The source repository records package and license checksums in `docs/research/mcp-sdk-lock.json`.

## llama.cpp

My Memory includes the unmodified arm64 macOS `llama-server` and its dynamic libraries from ggml-org/llama.cpp release b12774, revision `171527522610996f5f0acf12334e185156ca8f44`. Copyright (c) 2023-2026 The ggml authors. The included `LICENSE` contains the MIT license.

- [Upstream release archive](https://github.com/ggml-org/llama.cpp/releases/download/b12774/llama-b12774-bin-macos-arm64.tar.gz)
- [MIT license at the pinned revision](https://github.com/ggml-org/llama.cpp/blob/171527522610996f5f0acf12334e185156ca8f44/LICENSE)
- Archive SHA-256 `70311c4751ed3221e63f47769327dd088d7400f76dcfb81c66ec843db165814d`

The runtime is installed in `Contents/Resources/llama-b12774` in the application bundle. Its executable and libraries retain the upstream filenames and relative version links.

## EmbeddingGemma 2

Model preparation downloads the Q8_0 GGUF from the pinned ggml-org/embeddinggemma-2-GGUF release, licensed under Apache-2.0. The weights are stored in the selected data directory.

- [Pinned model card and attribution](https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/blob/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/README.md)
- [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0)

## toml_edit

My Memory uses toml_edit 0.25.18+spec-1.1.0 to preserve unrelated Codex TOML configuration. Copyright (c) Individual contributors. The crate offers MIT OR Apache-2.0; My Memory retains the MIT license in `docs/licenses/toml_edit-0.25.18-LICENSE-MIT.txt` and the application `Contents/Resources/licenses/toml_edit-0.25.18-LICENSE-MIT.txt`.

- [Pinned source](https://github.com/toml-rs/toml/tree/22ef745e668f5a6d25ca3d56063e7408aff73755/crates/toml_edit)
- The package and license checksums are recorded in `docs/research/client-bootstrap-lock.json`.

## toml_writer

toml_edit uses toml_writer 1.2.0+spec-1.1.0 for configuration serialization. Copyright (c) Individual contributors. The crate offers MIT OR Apache-2.0; its MIT license is retained at `docs/licenses/toml_writer-1.2.0-LICENSE-MIT.txt` and `Contents/Resources/licenses/toml_writer-1.2.0-LICENSE-MIT.txt`. Package and license checksums are recorded in `docs/research/client-bootstrap-lock.json`.

## IBM Plex fonts

The application embeds IBM Plex Sans KR regular, medium and semibold from `@ibm/plex-sans-kr@1.1.0`, plus IBM Plex Mono regular and medium from `@ibm/plex-mono@2.5.0`. Copyright © 2017 IBM Corp., SIL Open Font License 1.1. The complete notices ship in `resources/fonts/IBMPlexSansKR-LICENSE.txt` and `resources/fonts/IBMPlexMono-LICENSE.txt`, and in the app bundle’s `Contents/Resources/licenses/` directory. Pinned registry provenance, container conversion and asset checksums are recorded in [the font manifest](../resources/fonts/README.md).
