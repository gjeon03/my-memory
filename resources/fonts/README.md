# IBM Plex fonts

The native application embeds IBM Plex Sans KR (400, 500, 600) and IBM Plex Mono (400, 500) to match the user-approved design. No font network request is made at runtime. Copyright © 2017 IBM Corp. Licensed under SIL Open Font License 1.1; complete notices are included beside these files and in the macOS bundle.

## Pinned sources

- `@ibm/plex-sans-kr@1.1.0` — https://registry.npmjs.org/@ibm/plex-sans-kr/-/plex-sans-kr-1.1.0.tgz
  - Integrity: `sha512-oGwlBC7BYvcvOvs7d8SoumXJwNO3rjbplteyeYI7zgQmEWI+4qLdRhI/zBUO4Ioo55YymSMiMtRPqAAPZBrJqA==`
- `@ibm/plex-mono@2.5.0` — https://registry.npmjs.org/@ibm/plex-mono/-/plex-mono-2.5.0.tgz
  - Integrity: `sha512-STBJIPxPomOYPmBMO7z5TKPJUotAF9u3gAUumTqVgwgrAO+K4FRNh0MlhsoJjKhJKsMbBJR10/bk4inkj/wc1w==`

The complete hinted WOFF files were extracted from the registry archives after validating SHA-512 against the pinned package metadata. The WOFF containers were decompressed to sfnt (TTF) for egui: zlib-decompress each table, rebuild the sfnt directory with four-byte alignment, preserve all table bytes and original metadata, and recompute `head.checkSumAdjustment`. No glyphs, family names, metrics, hints, or license records were changed. The original family names are retained; this changes the container only.

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `IBMPlexMono-Medium.ttf` | 173,932 | `60b6cf113f3b1deb7806d8c0effddbd279804cadbddb7b0b0c9eef63d67266c1` |
| `IBMPlexMono-Regular.ttf` | 172,976 | `137ccc29dd625920ec1083eec7d41f00d6f342c63e00e8f4cb078196f7aa94e0` |
| `IBMPlexSansKR-Medium.ttf` | 2,505,984 | `6b1d973333c89c594eb099688ff25277d640439873b2792cbca18fcbfa9595e0` |
| `IBMPlexSansKR-Regular.ttf` | 2,533,776 | `83427cd1f3c141dac192372b403825bd32ab3ac4562aa2a4ea4916ca2b2fe034` |
| `IBMPlexSansKR-SemiBold.ttf` | 2,481,868 | `d787a41a2334ecccff55656bff8978477ee5d8fbd4893764a42eb1d75837f34c` |
