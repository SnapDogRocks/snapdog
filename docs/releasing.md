# Release process

SnapDog releases are fail-closed and use one compilation per target. Release
tarballs are the source of the binaries subsequently placed, byte-for-byte, in
Debian packages, AUR packages, Homebrew formulae and container images.

## How changes reach main

`main` is governed by a merge queue. A pull request is not merged the moment its
checks pass: it is queued, GitHub re-tests it on a temporary
`gh-readonly-queue/main/**` branch containing the entries ahead of it, and merges
it only if that combined state passes. This closes the gap that auto-merge leaves
open, since auto-merge will not bring a branch that has fallen behind up to date
and `main` requires branches to be up to date.

`CI Success` is main's only required check, so ci.yml triggers on `merge_group`
as well. Removing that trigger would stall every queued entry on a check that
never reports.

Release Please PRs queue like any other pull request, so the `vX.Y.Z` tag in step
1 below appears once the queue merges the PR rather than at the instant you click
merge.

## State machine

1. Merging the release-please PR creates the immutable `vX.Y.Z` tag and a **draft**
   GitHub release. Release Please dispatches `release.yml` once at that tag.
2. The workflow refuses non-SemVer refs, non-draft releases, or drafts which
   already contain assets. It resolves exactly one matching release across all
   pages of the release list and carries its numeric ID through publication.
   The tag lookup API only returns published releases and must not be used to
   find or validate a draft. Per-tag concurrency prevents overlapping runs.
3. WebUI, KNX database and target binaries are built once. Packaging jobs consume
   workflow artifacts; they never compile SnapDog again.
4. Separate jobs install and execute the direct `.deb` files, the signed APT
   repository, both Homebrew formulae and both AUR packages. The `.deb` payloads
   are byte-compared with the original build output. The notarized DMG, archives,
   package files and KNX database are collected and hashed.
   `.github/scripts/package-manifests.sh` writes the formulas and PKGBUILDs from
   the measured archives, makepkg writes `.SRCINFO`. The smoke tests install these
   very files, Homebrew from a run-specific local tap, and they are attested.
   Asset collection downloads only `snapdog-*`, `deb-*`, `knxprod` and
   `package-manifests` artifacts.
   The signed APT repository (including historical `.deb` files), build records
   and caches must not enter the release asset set.
5. Only after every verification succeeds are assets uploaded to the draft.
   Uploads never use `--clobber`. A clean download is compared byte-for-byte with
   the verified asset set.
6. The draft is published as a prerelease and then promoted to the latest release.
   Only then may the floating GHCR tags and the snapdog-os update PR be changed.
7. The `channels` job asks [release-hub](https://github.com/metaneutrons/release-hub)
   to publish the release to APT, Homebrew, the AUR and Sparkle, and waits. The hub
   accepts stable releases only, checks that this workflow built the files from the
   tagged commit, publishes them and reads the public result back.

This repository holds no credential for a package channel. It holds the key that
signs macOS updates; the hub knows only the public half and cannot sign one.

There is deliberately no `push: tags` or `release: published` trigger on the
release workflow. Adding either creates a second build and races publication.

## What CI does not build

The Dockerfile has two ways to get the server binary. A release uses the `prebuilt` stage,
which copies the binary from the `build` job (compiled with `--features snapdog/full`).
A plain `docker build .` uses the `compile` stage, which runs `cargo build` inside the
image. No CI job builds that stage, and the `docker-contract` job only runs
`buildx --check`. `feature_consistency.rs` checks that the `compile` line passes
`--features full`, nothing more. After you change that stage, build it by hand:

```sh
docker build --target binary -t snapdog-binary-test .
```

## Required secrets

- `RELEASE_PLEASE_APP_CLIENT_ID` and `RELEASE_PLEASE_APP_PRIVATE_KEY`: create the
  release PR, tag, draft and the single workflow dispatch. The app installation
  must have `contents: write`, `pull_requests: write` and `actions: write`;
  permission increases must also be approved on the organization installation.
- `ARCHIVE_DISPATCH_CLIENT_ID` (variable) and `ARCHIVE_DISPATCH_PRIVATE_KEY`: the App
  that may start workflows in release-hub, and nothing else.
- The Apple, Sparkle, ETS and snapdog-os secrets.
  The ETS key is mandatory for a release; an unsigned `.knxprod` is rejected.

The metadata job has job-local `contents: write` because draft listings require
push access, although its resolver only performs reads. Publication checks the
same release ID, tag, draft state and presence of assets before publishing by ID,
then reads that ID again to confirm publication.

The key that signs `deb.snapdog.cc` belongs to release-hub, which also documents its
rotation.

## Failure and recovery

A failed channel does not affect the release. Re-run the failed `channels` job, or
start the hub's workflow for that project and tag; repeating a request is harmless.

A run that fails earlier leaves an unpublished draft. It never changes package
channels. Do
not overwrite or retag an existing release. Diagnose the failed gate, then delete
only the incomplete draft assets through the GitHub UI before manually dispatching
`release.yml` at the existing tag. The workflow refuses a retry while any asset is
present, so recovery cannot silently mix outputs from different runs.

Once a draft has been published, it and its tag are immutable operational records.
Fixes require a new version and a new release-please PR.

Workflow code is loaded from the dispatched tag. If the workflow itself is
broken at an existing tag (as with the draft lookup in `v0.27.2`), changing `main`
does not repair a retry at that tag. Merge the fix and create a new patch release;
do not move the old tag or publish an unverified draft to bypass the gate.

## Local validation

Before merging release-process changes, run:

```bash
go run github.com/rhysd/actionlint/cmd/actionlint@v1.7.7 -ignore SC2015
python3 -m unittest discover -s .github/scripts -p 'test_*.py' -v
git diff --check
```

The real installation gates run only in the release workflow because they require
all target artifacts, Apple notarization and the repository signing secrets.
