# Publishing BulkParse

For routine releases, **push the version tag once**. The [release workflow](../.github/workflows/release.yml)
builds, tests, and checksums the packages before publishing them. Skip the
separate manual build on `main`. The tagged workflow would rebuild every package.

This follows the existing Bulkgrid SDK/CLI publishing setup: Node 24, npm
11.12.1, `--access public`, and GitHub OIDC trusted publishing with no npm token.
The Python path follows the Python SDK's separate build/publish jobs and `pypi`
environment. Unlike the monorepo's `sdk-v*`, `cli-v*` and `python-sdk-v*` tags,
this single-product repository uses one `vX.Y.Z` tag for all bindings and binaries.
There is no separate CLI version; it ships with `@bulkgrid/bulkparse`.

## Distribution

| Channel | Package / artifact | Installation after publication |
| --- | --- | --- |
| npm / Node / TypeScript | `@bulkgrid/bulkparse` | `npm install @bulkgrid/bulkparse` |
| npm CLI | Same package | `npx @bulkgrid/bulkparse parse report.docx` |
| npm / browser WASM | `@bulkgrid/bulkparse-wasm` | `npm install @bulkgrid/bulkparse-wasm` |
| PyPI | `bulkparse` | `pip install bulkparse` |
| crates.io | `bulkparse` | `cargo add bulkparse` |
| Rust CLI | `bulkparse-cli` | `cargo install bulkparse-cli --features ocr` |
| GitHub Releases | Five CLI archives and `SHA256SUMS` | Extract the matching archive |

The Rust release also publishes `bulkparse-ocr`, `bulkparse-ocr-native`, and
`bulkparse-pool`, in dependency order. Python imports remain `import bulkparse`.
PyPI and crates.io names are independent of npm scopes; their availability and
your account's rights must be confirmed before the first publication.

## The `@bulkgrid` namespace

You must own or have publishing rights in the **npm** user/organization named
`bulkgrid`. The GitHub organization of the same name does not grant npm rights.
Public scoped npm packages use `--access public`; the pipeline sets this explicitly.

There are seven npm packages to configure:

- `@bulkgrid/bulkparse`
- `@bulkgrid/bulkparse-wasm`
- `@bulkgrid/bulkparse-linux-x64-gnu`
- `@bulkgrid/bulkparse-linux-arm64-gnu`
- `@bulkgrid/bulkparse-darwin-x64`
- `@bulkgrid/bulkparse-darwin-arm64`
- `@bulkgrid/bulkparse-win32-x64-msvc`

The main package pins each platform package to the same version as an optional
dependency. npm installs the matching platform; no Rust compiler, post-install
build, or binary download script is needed. The wrapper rejects mismatched versions.
Platform packages contain the addon and CLI, not OCR model weights.

## One-time account configuration

Create GitHub environments `pypi` and `crates` in
`bulkgrid/bulkparse`. Restrict release tags/branches as appropriate for your team.
Publication jobs run only for matching tags in that repository, never branches or
forks. The npm job has no GitHub environment, matching the SDK and CLI workflows.

1. **npm:** secure the `bulkgrid` scope and publishing access. Configure each of
   the seven packages' trusted publisher with GitHub owner `bulkgrid`, repository
   `bulkparse`, workflow `release.yml`, and leave the environment field blank.
   Each package needs its own trusted publisher: the SDK and CLI's configuration
   does not authorize a different package/repository automatically. If npm
   requires the first version to exist before configuring trust, publish the
   exact tested npm tarballs from the tagged release run once with your authenticated
   npm account, then configure trusted publishing. Grant **direct publishing**,
   not only staged publishing. New trusted publishers must complete a successful
   publish within two days or npm expires them. An authentication check or a
   rerun that skips an existing version does not prove that activation occurred.
   Do not use disposable staged placeholders to establish trust: rejecting the
   last staged upload can remove the package registration and its publisher settings.
   The pipeline does not accept `NPM_TOKEN`
   or copy credentials from the monorepo. npm generates provenance automatically
   when supported for the trusted publication.
2. **PyPI:** register a pending publisher for project `bulkparse` (or configure its
   existing project), owner `bulkgrid`, repository `bulkparse`, workflow
   `release.yml`, environment `pypi`. No PyPI token is used by this pipeline.
3. **crates.io:** verify access to the five crate names. For first publication,
   provide a suitably scoped `CARGO_REGISTRY_TOKEN` in the `crates` environment.
   Then configure each crate's trusted publisher for the same repository/workflow,
   environment `crates`, and remove the bootstrap token. The workflow switches to
   `rust-lang/crates-io-auth-action` for short-lived credentials.
4. **GitHub Releases:** the job uses its built-in `GITHUB_TOKEN`; no personal token
   is needed. It creates the release only after all registry jobs succeed.

Do not put credentials into source files or chat. Public release setup does not
require publishing the private Bulkgrid application repository.

Official setup references:
[npm scopes](https://docs.npmjs.com/about-scopes/),
[npm trusted publishing](https://docs.npmjs.com/trusted-publishers/),
[PyPI pending publishers](https://docs.pypi.org/trusted-publishers/creating-a-project-through-oidc/),
[crates.io authentication action](https://github.com/rust-lang/crates-io-auth-action).

## Publish a release

1. Update the workspace version and `workspace.dependencies.bulkparse.version`
   in `Cargo.toml`, the CLI's native-OCR dependency version, and the Node/WASM
   `package.json` versions together. Use a stable `X.Y.Z` version. Python inherits
   the Rust workspace version. Regenerate `Cargo.lock` and update `CHANGELOG.md`.
2. Run `python3 scripts/release/check.py` and the relevant tests. Commit the
   release changes, push to `main`, and confirm **Validate** passes for that commit.
3. Tag the validated commit with the matching version using
   `git tag vX.Y.Z COMMIT_SHA`, then run `git push origin refs/tags/vX.Y.Z`.
   Replace `X.Y.Z` and `COMMIT_SHA` with the release version and commit hash.
4. Follow **Release packages** for that tag through completion. It tests the
   installed Node packages, CLI, Python wheels, rebuilt Python source archive,
   and packed WASM package. It verifies all 18 artifacts before registry uploads.
5. Confirm the new version is available on npm, PyPI, and crates.io. Check that
   the GitHub Release includes the CLI downloads and `SHA256SUMS`.

## Recovery and optional checks

If publication fails partway through, rerun the failed jobs on the original
run. npm checks archive integrity, PyPI skips existing distributions, and Cargo
skips existing versions. Never move a published tag or reuse a version for
changed source.

If a tag push did not start a release run, select the existing `vX.Y.Z` tag in
**Release packages → Run workflow** and check **publish**. Publishing from a
branch is blocked.

For **optional** package inspection without publication, select a branch and
leave **publish** unchecked. This runs the full build matrix and produces a
`release` artifact with checksums. Reserve it for cases such as testing changes
to packaging or the workflow itself.

To check GitHub-to-npm authentication for all seven packages without building or
publishing, run:

```sh
gh workflow run release.yml --repo bulkgrid/bulkparse --ref main \
  -f publish=false -f verify_npm_permissions=true
```

This mode takes precedence over the `publish` input and skips all build and
publication jobs. It requests short-lived package credentials through npm's OIDC
exchange, discards them without logging, and fails if any package rejects the
workflow. The same check runs before every normal npm publication. This verifies
authentication, not a real upload or the initial two-day publisher activation.

The main npm package is published after its platform dependencies. A registry
failure cannot undo a successful publication to another registry; fix the account
configuration and rerun failed jobs using the original tag/artifacts.

## Platform and OCR boundaries

- Node/CLI: Linux x64 and ARM64 built on Ubuntu 22.04 (glibc 2.35+), macOS x64 and
  ARM64 with deployment target 11, and Windows x64. Other targets are not advertised.
- Python: CPython 3.10+ stable-ABI wheels for the same architectures; Linux wheels
  target manylinux 2.28. Free-threaded Python and musl wheels are not built.
- OCR remains Rust inference. Models, ONNX Runtime and PDFium are installed
  explicitly with `bulkparse-setup-ocr --output DIRECTORY` (npm) or
  `node setup-ocr.mjs --output DIRECTORY` from a CLI archive. Standard parsing
  needs none of those downloads. Setup currently pins Linux x64/ARM64 and macOS
  ARM64; Windows and Intel macOS require manual OCR library provisioning. If the
  pinned ONNX Runtime GitHub archive returns 404, setup uses Microsoft's npm
  archive for the same runtime version, verifies archive and library checksums,
  and extracts only the native library without running package install scripts.
  A checksum mismatch fails instead of switching sources. Python
  users can run the same setup utility from a CLI archive or provide their own
  matching native configuration. See [OCR configuration](ocr-bindings.md).
- WASM has a separate package and does not include native OCR model inference.

The package tests confirm loading and document conversion on the release runners.
They do not replace the OCR accuracy benchmark or production service validation.

## Development checks without publishing

```sh
python3 scripts/release/check.py
npm run build --prefix bindings/node
cargo build --locked --release -p bulkparse-cli --features ocr
npm run build --prefix bindings/wasm
npm run release:pack --prefix bindings/node -- native
npm run release:pack --prefix bindings/node -- shared
npm run release:test --prefix bindings/node
```

Outputs go to ignored `dist/release/` and `target/release-packages/`. These
commands build the current host's native package. The tagged workflow builds
the other platforms.
