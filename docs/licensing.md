# Technology Licensing

**Status:** Engineering inventory, not legal advice or release approval.
**Snapshot:** 2026-11-24, based on the checked-in manifests and lockfiles.

This guide covers the technologies currently used by ARC and the media
technologies approved for future work. The more detailed
[dependency license inventory](dependency-license-inventory.md) records an
earlier full-graph metadata review; regenerate it for each release rather
than treating its package counts as current.

Update this guide whenever project technologies, dependencies, licenses, or
deployment images change. Record what was added, removed, or changed, and
distinguish planned components from those actually shipped. Refresh the
full-graph inventory and release review when the dependency closure changes.

The source-tree network-interface work enables the `network` feature of the
already locked `sysinfo` crate and adds it to `arc-gstreamer`. Strict Linux
UDP interface binding also uses the Rust `gio` and `socket2` crates. Recheck
their complete platform-specific dependency closure, notices and distribution
inventory before release; this feature change is not a release approval.
The experimental 2026-12-14 test deployment uses
`arc-phase6-{api,ui,worker}:32d118d3`, rebuilt from the existing Dockerfiles
for Phase 6 with no new dependencies. The previous `arc-gpo-api:32d118d3`,
`arc-gpo-ui:32d118d3` and `arc-interface-worker:32d118d3` images remain the
rollback; before Phase 6 the GPO slice rebuilt only the API and UI images.

The 2026-12-04 experimental test deployment now uses
`arc-phase45-api:20261204`, `arc-phase45-ui:20261204` and
`arc-phase45-worker:20261204a`; earlier source-only/no-image-change milestone
notes below are historical. The API build stage is explicitly Bookworm to
match its runtime's glibc family. No Rust/npm manifest dependency was added.
The worker's selected plugin allowlist now includes HTTP/Soup, HLS, playback,
typefind functions, GIO, MPEG-TS muxing, multifile, voaacenc, Shout, LAME and
Ogg. Packaged factory inspection reports LGPL for the selected plugin modules;
the existing AAC-decoder-only, GPL/nonfree-disabled FFmpeg build remains.
No GPL FAAD or broad codec plugin bundle is copied into the runtime.

Additional runtime packages include `libmp3lame0` 3.100-6, `libogg0` 1.3.5-3,
`libshout3` 2.4.6-1+b1, `libsoup-3.0-0` 3.2.3-0+deb12u2 and
`libvo-aacenc0` 0.1.3-2. The selected adaptive-demux and URI-downloader support
libraries are copied alongside the existing MPEG-TS/codec-parser libraries.
Base/good/bad plugin copyright notices now accompany the existing gst-libav
notice and exact patched FFmpeg source archive. Installed runtime packages
retain their distribution notices. Factory metadata, notice inclusion and
successful packaged HLS encoding/HTTP playback are engineering evidence, not
full transitive-license, corresponding-source/SBOM or redistribution approval.

The source-tree HLS idle-start lifecycle adds worker-control protocol 3 but
changes no dependency manifests, production plugin selection or deployed
images. Its disposable generated-media tests use the previously documented
HLS/HTTP test stack; production packaging and license closure remain open.

The initial source-tree automation TCP listener, administrator key APIs and
command audits reuse existing Tokio, Axum, PostgreSQL/SQLx, Rand, Base64,
SHA-256, Chrono and Serde dependencies. No manifest, native plugin or deployed
image changes are introduced by this slice. Its disposable real-RTP acceptance
uses the already-listed GStreamer runtime and PostgreSQL test image; it does
not approve a new release or close existing packaging/license gates.

The experimental output-ownership migration and worker wrapper reuse the existing
PostgreSQL/SQLx, Tokio and Rust dependency graph. They add no dependency manifests,
native plugins or distributed/deployed images; ownership tests use an isolated
PostgreSQL 16 fixture and the existing developer build image.

The real-output ownership tests add SQLx as an `arc-worker` dev-dependency,
reusing the existing locked workspace package. This changes the lockfile's
worker dependency list but adds no registry packages or production dependency
versions. The normal Windows worker/diagnostic graph and selected native runtime
are unchanged; the delivered diagnostic's earlier lockfile hash is build
provenance, not the hash of the current working lockfile. Missing RTP plugins
were restored from distribution Good/Base bundles only in disposable test
containers; those images are not shipped.

The Windows x86-64 developer build used an isolated MSYS2 UCRT64 toolchain
and broad GStreamer 1.28.9 Base/Good/Bad test packages. The native WASAPI
plugin reports LGPL in its metadata; this is not a review of its transitive
DLLs or the broad package collection. No Windows runtime or plugin bundle is
approved for release. A local-only experimental audio diagnostic was prepared
for operator testing, not redistribution. A release must inventory the exact selected DLLs,
plugins, dependencies, licenses, and notices and satisfy the existing
media-stack GPL/AGPL exclusion before packaging.

An isolated Windows x64 RTP-to-WASAPI experiment selected individual core,
WASAPI, RTP, RTP manager, UDP, audio converter, app and test-tone plugins.
Static import inspection of those test files and the worker found GStreamer,
GLib, libffi, GCC runtime, gettext runtime, libiconv, ORC, PCRE2, winpthreads
and zlib DLLs in addition to Windows imports. Package ownership was checked
against the installed MSYS2 packages. The test-tone plugin and inspection
tools are test-only, and this static inventory is not a complete runtime or
distribution inventory: dynamically loaded modules, Rust dependencies,
Windows components, source offers and notices still require review.

The installed MSYS2 gettext-runtime package metadata lists GPL-3.0-or-later
and LGPL-2.1-or-later; its `libintl-8.dll` is in the observed static closure.
The libgcc and libstdc++ package metadata lists GPL-3.0-or-later with the
GCC runtime exception. Package-level labels alone do not establish the terms
of each shipped file or whether these components satisfy the project's
media-stack exclusion. Resolve those questions against the actual files and
project policy before selecting or distributing a Windows runtime.

For a candidate MSYS2 gettext-runtime 1.0 package, the upstream
[intl build recipe](https://github.com/autotools-mirror/gettext/blob/v1.0/gettext-runtime/intl/Makefile.am)
identifies the libintl source directory as LGPL-2.1-or-later, and the
[MSYS2 recipe](https://github.com/msys2/MINGW-packages/blob/master/mingw-w64-gettext/PKGBUILD)
installs that directory's LGPL text alongside the package-wide GPL text.
This narrows the review but does not establish the complete contents or
provenance of a particular `libintl-8.dll` binary.
The [GCC runtime exception](https://www.gnu.org/licenses/gcc-exception-3.1.html)
is an additional permission under GPL-3.0, not a change to an LGPL license.
The owner confirmed that the media-stack GPL/AGPL exclusion remains strict:
GPL-licensed GCC runtime binaries are excluded even with this exception.
The earlier UCRT64 experiment is therefore not an approved runtime package.

The official [GStreamer Windows downloads](https://gstreamer.freedesktop.org/download/)
also offer an MSVC x86-64 build. It is an alternative to investigate, not an
approved runtime: its selected plugins, dynamically loaded dependencies,
binary provenance, notices, and compatibility with ARC still require testing
and review.

An isolated experiment extracted the official 1.26.11 MSVC x86-64 runtime MSI
after matching its SHA-256 to the upstream checksum
(`31cbc21fa0950b5c1e79c80959b2799805cb05a7a35953a13a9f790776137605`).
The broad MSI includes `libgcc_s_seh-1.dll`; it must not be distributed as the
ARC runtime. Recursive PE import inspection of selected core, WASAPI, RTP,
RTP manager, UDP, audio converter and app plugins and the plugin scanner did
not reach that DLL. It did reach `intl-8.dll` and other third-party DLLs;
their exact binaries, provenance, licenses and notices remain unreviewed.
Static imports do not capture dynamic loading or Windows runtime prerequisites.

The Cerbero 1.26.11 tag's
[GLib recipe](https://github.com/GStreamer/cerbero/blob/1.26.11/recipes/glib.recipe)
depends on `proxy-libintl` on Windows. The corresponding
[proxy-libintl recipe](https://github.com/GStreamer/cerbero/blob/1.26.11/recipes/proxy-libintl.recipe)
identifies version 0.4, an LGPL-2.0-or-later license, a source checksum, and a
local patch. The extracted `intl-8.dll` has SHA-256
`3e754c4e378f6a4e44268233dcf18dd68d2ef05e8edc1670f28ffa64ff0e0bf7`
and embeds a debug-symbol path under `proxy-libintl-0.4`. That strengthens
the identification, but does not independently verify every binary component
or build option. Notices and the remaining dependency review are still required.
The selected RTP/WASAPI candidate's other third-party DLLs also embed Cerbero
build paths identifying libffi 3.2.9999, GLib 2.80.5, ORC 0.4.41, PCRE2
10.42 and zlib 1.3.1. The 1.26.11 recipes identify their respective licenses
as MIT, LGPL-2.0-or-later, BSD-3-Clause, BSD-3-Clause and zlib. Embedded paths
and recipe metadata are evidence, not a substitute for reviewing the exact
binary contents, dynamic loading, source obligations and notices.
With the same isolated plugin selection, `gst-inspect-1.0` reports `LGPL`
for coreelements, app, audioconvert, audioresample, rtp, rtpmanager, udp and
wasapi. Plugin metadata alone does not establish transitive licensing.

On Windows, an isolated copy of those plugins plus test-only inspection,
launcher and tone-generator components exposed `wasapisink` and completed a
generated RTP L16 pay/depay audio graph to `fakesink`. The plugin search was
restricted to that copy and `shout2send` was unavailable.

An isolated Linux cross-build using `cargo-xwin` 0.24.2 and LLVM built the
source-tree worker for `x86_64-pc-windows-msvc` against the official 1.26.11
development MSI, whose SHA-256 matched the upstream checksum
(`af0a0720692052aaf5fb0cf2847ef34a87016ef0f914328d516f049e6c86f587`).
The worker and a narrow RTP/WASAPI plugin selection had 27 files in their
recursive non-system PE import closure, including `intl-8.dll` but not
`libgcc_s_seh-1.dll`. On a Windows host, that worker initialized GStreamer
with a private plugin path and reached the deliberately invalid database URL
without connecting to a database. This is a startup probe, not a complete
media test. Dynamic dependencies, Windows prerequisites, provenance and
notices remain unreviewed; no WASAPI hardware was opened and no package is
approved for deployment.
The updated source tree, including L24-to-WASAPI, was subsequently cross-built
against the same MSVC runtime. On Windows, its endpoint graph test and the
L16 and L24 PCM conversion tests passed with a private plugin path and fatal
GStreamer criticals. These tests did not open an audio device.

The 2026-12-03 experimental Windows worker installer uses the same verified
official MSVC runtime/development artifacts, not the broad MSI/MSYS2 runtime
bundles. Its selected eight-plugin payload has 28 native PE files in the
recursive static import closure, with no GCC runtime import. The worker-specific
Windows normal/build Rust inventory covers 230 packages and includes available
upstream license/notice files for each. It is conservative, not an executable
SBOM. Native graph/PCM, ownership/cleanup and isolated TLS controller RTP
lifecycle tests pass; startup module sampling sees only the selected package
and Windows system modules. Sampling, hashes and upstream notice collection do
not establish complete dynamic loading, exact corresponding-source obligations
or release approval. The installer remains local-only and non-redistributable;
see [worker candidate notices](../scripts/windows-worker/THIRD-PARTY-NOTICES.txt).
Sampling loaded modules during the L24 PCM test found only the selected
candidate directory and Windows system directories. Sampling is not a
complete dynamic-dependency audit and does not cover hardware, network or
other media paths.
The standalone diagnostic's Windows-target Rust normal/build dependency
metadata was inventoried separately in the
[dependency license inventory](dependency-license-inventory.md#windows-audio-diagnostic-candidate).
The operator-approved local test package contains a selected MSVC runtime,
the identified Rust and selected runtime notice files, and file hashes.
Its static import closure did not include `libgcc_s_seh-1.dll`; this does
not complete dynamic-dependency, binary or notice review.
The diagnostic's float-only WASAPI output correction adds a second use of
the already-selected `audioconvert` element after the 16-bit PCM stage. It
adds no dependencies or runtime plugins; the local diagnostic executable
and its hash inventory were refreshed.

The 2026-12-02 validation-fix rollout uses
`arc-validation-inputs-{api,ui}:20261202` and
`arc-validation-inputs-worker:20261202a`. It changes no dependency manifests
or production plugin selection. API and worker OS package inventories matched
the earlier completion images; exact license/SBOM release closure remains open.
The private rollout backup retains image identities and allowlisted source
manifests, including uncommitted changes.

Earlier on 2026-12-02 the test server replaced its Phase 3 software-GPIO images with
`arc-phase3-completion-{api,ui,worker}:20261202`. This rollout adds no
dependency-manifest change. Live license release review remains pending.

Phase 4 transport profiles may use existing GStreamer HLS/HTTP, MPEG-TS,
Shout/Icecast and platform sink elements. Distribution/plugin license metadata
must be inventoried before those elements are shipped or enabled as production
defaults.

The 2026-12-02 source-tree UDP/SRT pass-through correction uses existing
UDP/SRT/core elements and removes unnecessary demux/mux from routing.
Preview uses the existing MPEG-TS decoder branch. No manifests, production
plugin allowlists or deployed images changed. Test-only distribution plugin
bundles were installed in a disposable build container for generated AAC and
regression fixtures; those bundles are not production license evidence.
The byte-transport tests also pass against the unchanged packaged worker
runtime libraries. HLS/Icecast plugin review and release closure remain open.

The following source-tree streaming milestone selects the GStreamer
`voaacenc` AAC-LC encoder for HLS, with `aacparse`, `hlssink2`, `mpegtsmux`,
`splitmuxsink` and `giostreamsink`. HTTP input tests use `souphttpsrc`,
`hlsdemux`, `decodebin` and the existing AAC/MP3/Opus decoders. In the
disposable Debian test runtime, `gst-inspect-1.0` reports LGPL for the HLS,
voaacenc and Shout plugin modules. This is plugin metadata, not dependency
closure or approval of the broad test bundles. Inventory the encoder's
`libvo-aacenc` dependency and the HTTP/HLS/muxer dependencies and notices
before adding them to the production allowlist. No production Dockerfile,
dependency manifest or deployed image changed. The shipped FFmpeg build
remains AAC-decoder-only; no GPL FFmpeg encoder configuration is introduced.
The next source-tree publishing milestone selects `lamemp3enc` plus
`mpegaudioparse` for MP3 and `opusenc` plus `oggmux` for Ogg/Opus, both through
`shout2send`. Disposable GStreamer 1.22 inspection reports LGPL for the LAME,
Opus, Ogg and Shout plugin modules. Review the actual libmp3lame, libopus,
libogg, libshout and transitive dependencies/notices before production
allowlisting; factory presence or plugin metadata is not release approval.
No Cargo manifests, production Dockerfiles or deployed images changed.

Phase 6 any-to-any routing (source tree, 2026-12-14) adds no package or
manifest. It reuses the already-inventoried `voaacenc`/`aacparse` and
`lamemp3enc`/`mpegaudioparse` encoders with `mpegtsmux` for PCM to MPEG-TS,
and `tsdemux` with `avdec_aac` (decoder-only FFmpeg) or `mpg123audiodec` for
MPEG-TS to PCM. Removing HLS and Icecast outputs means ARC no longer selects
`hlssink2`, `splitmuxsink`, `shout2send` or the Opus/Ogg encoders; their
packages may still be present in the worker image until a later image
reduction, and the notice review above still applies while they ship.

Icecast 2.4.4 was installed solely as an isolated, loopback test-server
executable and is not linked into, included with or selected as an ARC
production dependency. Debian identifies that external test server as GPL-2;
do not include it in the production media-stack allowlist or treat the broad
test container as distributable worker packaging. The GitHub Actions Rust
test runner also installs the distribution `icecast2` package solely for
loopback integration tests; it is not included in production images. The
additional CI media and metadata tests use the same test-only server and
distribution plugin packages; they add no production dependencies.
The evaluated MPL-2.0
`gst-plugin-icecast` 0.15.4 was not selected: its credential handling does not
support all valid passwords. The user chose to defer AAC publishing rather
than carry a patched publisher. Its disposable evaluation build is removed
with the test container; it changes no ARC dependency closure.

The deployed UDP delay candidate uses the existing GStreamer core `queue`
and `identity` elements; it adds no media dependency.

The 2026-12-01 software GPIO test deployment replaces the API, UI and worker
images with `arc-phase3-software-gpio-{api,ui,worker}:32d118d3`. This feature
adds no dependency-manifest changes. Runtime OS package inventories compared
equal to their respective prior images; the comparison is retained with the
private rollout backup. This is not a full release license or notice review.

## ARC's own code

The Rust workspace declares `MIT OR Apache-2.0` in `Cargo.toml`. The project
owner confirmed that this is the intended ARC project license. It is not a
third-party license or evidence of release approval. The repository currently
includes [MIT](../LICENSE-MIT) and [Apache-2.0](../LICENSE-APACHE) license
texts; the owner confirmed the copyright notice `Copyright (c) 2026
POC-Rockstar`. Release packages must include the applicable license texts and
notices. The UI package is marked private and does not declare a separate
license.

## Current direct dependencies

Versions below are resolved versions in `Cargo.lock` and
`ui/package-lock.json`; licenses are package metadata, not independent legal
verification. An `OR` expression offers alternative licenses, whereas `AND`
requires attention to all listed terms.

| Technology | Locked version | Declared license | Use |
|---|---:|---|---|
| async-trait | 0.1.92 | MIT OR Apache-2.0 | Rust async interfaces |
| Argon2 | 0.5.3 | MIT OR Apache-2.0 | Administrator password hashing |
| Axum | 0.8.9 | MIT | HTTP API |
| base64 | 0.22.1 | MIT OR Apache-2.0 | Opaque administrator session tokens |
| Chrono | 0.4.45 | MIT OR Apache-2.0 | Dates and times |
| rand | 0.8.8 | MIT OR Apache-2.0 | Cryptographically secure authentication tokens and password salts |
| rustls | 0.23.46 | MIT OR Apache-2.0 | Worker WebSocket TLS client |
| rustls-pemfile | 2.2.0 | MIT OR Apache-2.0 | Parse optional worker CA trust bundles |
| Serde / serde_json | 1.0.229 / 1.0.154 | MIT OR Apache-2.0 | Serialization |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | One-way hashes for bootstrap, recovery and session credentials |
| SQLx | 0.8.6 | MIT OR Apache-2.0 | PostgreSQL access and migrations |
| sysinfo | 0.37.2 | MIT | Worker CPU and memory utilization telemetry |
| subtle | 2.6.1 | BSD-3-Clause | Constant-time worker and administrator token comparisons |
| Tokio | 1.54.1 | MIT | Asynchronous runtime |
| Tower | 0.5.3 | MIT | HTTP service testing |
| tracing / tracing-subscriber | 0.1.44 / 0.3.23 | MIT | Logging and tracing |
| UUID | 1.29.3 | Apache-2.0 OR MIT | Identifiers |
| webpki-roots | 1.0.12 | MPL-2.0 | Bundled public TLS trust roots |
| Emotion React / Styled | 11.14.0 / 11.14.1 | MIT | UI styling |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | Worker and API WebSocket handling and API session tests |
| GStreamer Rust bindings | 0.25.4 | MIT OR Apache-2.0 | Worker media-plane adapter |
| gstreamer-app Rust bindings | 0.25.2 | MIT OR Apache-2.0 | Worker PCM preview tap and integration-test receivers |
| Material UI | 7.3.11 | MIT | UI components |
| TanStack React Query | 5.108.3 | MIT | UI data fetching |
| React / React DOM | 19.3.1 / 19.3.1 | MIT | UI runtime |
| React type definitions / React DOM type definitions | 19.3.0 / 19.3.0 | MIT | UI development |
| Vite React plugin | 5.2.0 | MIT | UI build |
| TypeScript | 5.9.3 | Apache-2.0 | UI type checking |
| Vite | 7.3.8 | MIT | UI build and development server |
| Vitest | 5.1.1 | MIT | UI tests |
| tokio-tungstenite | 0.29.0 | MIT | Worker WebSocket client and API session tests |
| url | 2.5.9 | MIT OR Apache-2.0 | SRT URI construction and host validation |

These are only direct dependencies. Transitive packages, build tooling,
generated assets and target-specific dependencies can have different terms.
For example, the earlier inventory identifies CC-BY-4.0 compatibility data
and Unicode and CDLA-licensed Rust dependencies.

The PostgreSQL worker registry uses the already-listed async-trait, Chrono,
Serde and SQLx packages. The capacity reservation adapter and its PostgreSQL
migration, and the planned assignment adapter and its migration, also use
existing dependencies; none adds third-party packages.
The worker drain-request and PostgreSQL scheduler foundations also add no
dependencies or technologies. The Phase 1 requirement estimator likewise uses
existing project code and adds no third-party packages.
Exposing the estimate in the route planner and UI also adds no dependencies.
The atomic pipeline-planning workflow uses the existing SQLx and domain code
and adds no third-party packages.
Persisting route revision references and configuration snapshots adds only a
PostgreSQL migration and no external dependencies.
Exposing revision-pinned assignment planning uses the existing Chrono, Serde,
Axum and infrastructure dependencies; Chrono is now a direct dependency of
the API crate. No third-party package or new technology was added.
Worker command identity and generation-fencing groundwork use the existing
Serde and async-trait dependencies; the PostgreSQL fence and command ledger use
existing SQLx support. No third-party package was added.
Worker preview cleanup tracking promotes the existing async-trait test
dependency to a direct production dependency; no package was added.
The preview close handshake promotes the existing futures-util test dependency
to an API runtime dependency; no package was added.
The experimental worker PCM preview tap promotes the existing gstreamer-app
binding from a test dependency to a runtime dependency. It uses the app and
audioconvert plugins already included in the worker image; no new native
plugins or packages are added. Release binary and package inventories still
need regeneration and review.
The experimental browser preview player uses the browser-provided Web Audio
and WebSocket APIs and adds no third-party package; its connected operator
controls are deployed on the test host.
The experimental worker tap also promotes the existing Tokio dependency from
test-only to runtime for bounded asynchronous PCM reception. Tokio was already
included in the worker; no new package or native plugin is introduced.
The API command dispatcher reuses the workspace `arc-worker` crate and existing
Tokio/WebSocket dependencies; it adds no third-party package.
Provider-backed worker credential verification adds `subtle` for constant-time
comparison. It was already present transitively in the lockfile; its direct
use is now listed above.
The local JSON environment credential provider reuses Serde and adds no
third-party packages.
Administrator authentication adds Argon2 password hashing, cryptographic token
generation, and token hashing. Cookie sessions use HttpOnly/SameSite settings
and CSRF tokens; no additional authentication framework was introduced.
The API WebSocket feature uses Axum's existing WebSocket support. The
tokio-tungstenite and futures-util direct dependencies support the worker's
production WebSocket client and API session tests. The GStreamer Rust bindings
and `url` support the isolated `arc-gstreamer` adapter. Their locked packages,
together with the other transitive WebSocket and GStreamer packages, remain
subject to the release-time dependency inventory.
Optional worker private-CA trust uses `rustls` and `rustls-pemfile`, while
`webpki-roots` preserves the bundled public trust roots.
The optional Certbot sidecar adds an ACME issuance/renewal image but no Rust
workspace package; record its exact image digest and package SBOM for releases.

Key WebSocket transitive packages include `tungstenite` 0.29.0
(MIT OR Apache-2.0) and `data-encoding` 2.11.1 (MIT), based on the locked
package metadata.

## Deployment and build technologies

| Technology | Current use | License information |
|---|---|---|
| PostgreSQL 16 | Database in Compose | [PostgreSQL License](https://www.postgresql.org/about/licence/); preserve the required notices. |
| NGINX 1.29 | Serves the UI in the runtime image | [BSD-2-Clause](https://nginx.org/LICENSE); preserve the applicable source or binary notices. |
| Certbot 5.10.0 | Optional ACME certificate issuance and renewal image | [Apache-2.0](https://github.com/certbot/certbot/blob/master/LICENSE.txt); inventory the exact image and bundled Alpine packages for release. |
| GStreamer 1.22 runtime | Worker RTP, ALSA and SRT pipeline plugins | Required components and selected source files are LGPL-2+. The core parser is generated with Bison's exception and ships through `libgstreamer1.0-0`. SRT is MPL-2.0 as approved for Phase 1. Preserve notices and source obligations. |
| Rust toolchain | API build image (`rust:1-slim`) and worker build image (`rust:1-bookworm`) | Rust is generally [MIT OR Apache-2.0](https://github.com/rust-lang/rust/blob/master/LICENSE-MIT); toolchain components and bundled dependencies may differ. |
| curl/libcurl | API runtime healthcheck package | curl license (MIT-style); preserve applicable notices. |
| Node.js 22 | UI build image | Node.js is generally [MIT](https://github.com/nodejs/node/blob/main/LICENSE); bundled components have their own notices. |
| Debian Bookworm / Alpine Linux | Base images for API, worker, UI, database and build stages | Distributions contain many separately licensed packages. Inventory the actual packages in each exact image; neither image has a single blanket license. |

Image tags are not a complete license inventory: base images and installed OS
packages can change, and build-stage dependencies differ from distributed
runtime contents. Record image digests, package versions, licenses, and
notices per target artifact.

### Media-enabled test deployment identities

The isolated Linux x86_64 test deployment now enables the existing optional
worker and NGINX TLS ingress and refreshes the API/UI. No Rust/npm dependencies
or bundled media plugins were added. Imported runtime image identities are:

| Artifact | Docker image identity |
| --- | --- |
| Updated ARC API, including saved Take/Unroute actions | `sha256:673844b0b9b00d9935348a434631c723690a4494b01fbb5aac735c53b1a33909` |
| Backup API fallback, baseline behavior with migration 14 embedded | `sha256:6972a43c20d1ba54a530aec9d4737c5bb2dca09769c35f2a7be4f9c8685d0892` |
| ARC worker, including idle WSS keepalive fix | `sha256:0384b5c2ec28297da3efbfaeaa80731c3e9155c2fd9233dd72a7e1855b2df3d0` |
| Worker TLS ingress (`nginx:1.29-alpine`) | `sha256:5616878291a2eed594aee8db4dade5878cf7edcb475e59193904b198d9b830de` |
| Updated ARC UI, including Active resource labels | `sha256:e5054c6b49334ea269a43a061f35aa452b93c134c5beae51aa0400b2ba6fd143` |
| Previous ARC UI fallback, including API error details and three-state Salvo selections | `sha256:50dfb40ed8bfe397f8243c84969c3b468c9883381d9fc8ceb4d579d7173f2266` |

These are Docker image/index identities, not the separate image configuration
digests. The private test-host backup retains image/source archives and exact
SHA256 manifests. Existing host ALSA/GStreamer validation scripts are external
test tools, not additions to the shipped worker image. Enabling these test
artifacts does not close the release package/SBOM, notice or legal-review gates.
The keepalive rebuild replaces only the worker executable on the original
runtime image; runtime packages/plugins are unchanged. Rustfmt was installed
only in the non-shipped cached build stage after a missing-tool failure.
The API/fallback rebuilds replace only the executable; their runtime base
layers are unchanged. Rustfmt, Clippy and matching native GStreamer test
dependencies were installed only in the non-shipped verification environment
after missing-tool/native-library failures.
The UI error-reporting, Salvo-selection and Active-label rebuilds change only the application
bundle on the existing NGINX runtime; npm dependencies and runtime packages
are unchanged.

## Phase 1 media runtime

The opt-in worker image installs GStreamer core, the Base support library
(`libgstreamer-plugins-base1.0-0`) and the ALSA plugin, but not the full Base,
Good or Bad plugin bundles. The earlier baseline image copied `libgstapp.so`,
`libgstaudioconvert.so`, `libgstudp.so`, `libgstrtp.so`,
`libgstrtpmanager.so` and `libgstsrt.so` from non-shipped Debian plugin
extraction stages. The SRT runtime library separately. The current test-host image additionally includes the
preview plugins described below.
The user approved LGPL GStreamer components and
[Haivision SRT under MPL-2.0](https://github.com/Haivision/srt/blob/master/LICENSE)
for Phase 1, with GPL/AGPL media components excluded from the media stack and
its dependencies. This exclusion does not apply to base OS packages; their
licenses, notices and obligations still require inventory and review.
GStreamer's
[licensing guidance](https://github.com/GStreamer/gstreamer/blob/main/subprojects/gst-docs/markdown/frequently-asked-questions/licensing.md)
describes the framework and plugin licensing; individual plugins and external
libraries must still be checked. LGPL and MPL distribution obligations,
including applicable notices and source/modification requirements, need
review for the actual artifacts and linking/distribution method. Codec and
patent considerations are separate from software copyright licenses.

The Debian `gstreamer1.0-plugins-bad` package also contains unused GPL plugins
(`dtsdec`, `faad`, `mpeg2enc`, `mplex`, `resindvd`, and `x265`) and plugins with
unknown license metadata (`mpegpsdemux`, `rtponvif`, and `voamrwbenc`). These
are excluded from the final worker image. The required app, audioconvert,
coreelements, ALSA, UDP, RTP, RTP-manager and SRT plugins report LGPL metadata
on AMD64 and emulated ARM64; the separately licensed MPL-2.0 SRT runtime
library is installed. The final images also omit `libaa1`, `libcaca0` and
`libdv4` from the full good-plugin bundle; `libdvdnav4` and `libdvdread8` are
absent as well. Full per-target OS dependency/license and notice review
remains a release gate. The targeted SBOM and plugin findings are summarized in
[dependency-license-inventory](dependency-license-inventory.md). Current Linux
image SBOMs describe local builds only: no release image digests or Windows
worker artifact are available for release review.

The test-host MPEG-TS preview worker image also copies
`libgstmpegtsdemux.so`, `libgstopus.so`, `libgstmpg123.so`,
`libgstaudioparsers.so`, `libgstaudioresample.so` and the
`libgstmpegts-1.0.so.0` and `libgstcodecparsers-1.0.so.0` support libraries.
It installs `libopus0` and `libmpg123-0`. In the isolated Debian Bookworm
test environment the five plugins report LGPL metadata; Debian records Opus
under BSD terms and mpg123 under LGPL-2.1. The source and binary dependency
closure, exact image digests, notices and target architectures still require
review before distribution. The worker image under development also copies
Debian's `libgstlibav.so` and builds FFmpeg's AAC decoder from Debian source
with shared libraries, GPL and nonfree components disabled, and automatic
external dependencies disabled. The patched source archive, LGPL-2.1 text,
build configuration, Debian source version and GStreamer libav package notice
are included in the image. One isolated x86-64 build used Debian FFmpeg source
`7:5.1.9-0+deb12u1` and GStreamer libav `1.22.0-2`; its FFmpeg configuration
reported LGPL-2.1-or-later with only the AAC decoder and parser enabled.
The libav plugin resolved to the custom shared libraries, whose direct
dependencies were libc, libm and the custom FFmpeg libraries. This evidence
does not replace full source, binary, notice, architecture and distribution
review. The source archive includes optional GPL-licensed source files that
are not enabled in the build. The Phase 3 test deployment uses API image
`sha256:83e8581bc7f0c71bdb328a6910ad1467bbea2364beef21030c864a7e91242ebe`,
UI image `sha256:435184e20e4029c28ae9d80a766e2ddf28f033237f4c576b6139b8dee6955803`,
and worker image
`sha256:c69f699fac739922afb57be0cc811475cb18e9a6415c9da2098d21b5e861ab5f`.
The provenance worker's installed package inventory and copied
GStreamer/FFmpeg library checksums match the prior monitor worker. The TCP,
GPIO isolation, heartbeat, appsrc, discontinuity, monitor and provenance changes add no
dependencies or media plugins. These test images are not release approval or a complete
release inventory. The GPL FAAD plugin
and full plugin bundles are not included. The Opus plugin also contains an
encoder; the separate MP3 and AAC test-encoder plugins are not copied into
the worker image.

The GitHub Actions media test environment additionally installs the
distribution `gstreamer1.0-libav` package to run decoder tests. It is a CI-only
test dependency, not the worker's packaged FFmpeg implementation or evidence
of release-image license compliance.

Debian's GStreamer core copyright metadata labels the generated parser header
`gst/parse/grammar.tab.h` GPL-3+. Debian's Meson build generates
`grammar.tab.c` and `grammar.tab.h` with Bison, includes the header from
`parse.l`, and adds both parser outputs to the `gstreamer-1.0` library. The
Debian `libgstreamer1.0-0` package ships that shared library, not the generated
header separately. Reproduction with Bookworm Bison 3.8.2 confirmed the Bison
special-exception notice in both generated outputs; Bison's published
[conditions](https://www.gnu.org/software/bison/manual/html_node/Conditions.html)
confirm the exception applies to output containing that notice. The technical
generator and package-to-binary scope is resolved; package notices and full
release license closure still require per-artifact review.

RTP, SRT, MPEG-TS, ALSA and audio format names in ARC profiles do not by
themselves establish the license of a particular implementation. Inventory
the actual libraries, plugins, firmware and OS packages when selected.
The Device Server SDK and other future integrations are not inventoried or
approved here.

## Release checklist

1. Confirm ARC's own license and include its license texts and notices.
2. Generate an SBOM and complete license/notice inventory from the locked
   dependencies and exact build and runtime artifacts for each supported target.
3. Review all transitive dependencies, bundled assets, image packages and
   license expressions against the project's GPL/AGPL exclusion and any other
   applicable policy; resolve unknown licenses before release.
4. Include required third-party notices, license texts, attribution and any
   applicable source-offer or modification information with distribution.
5. Obtain appropriate legal and owner approval; this guide is not a substitute
   for that review.
