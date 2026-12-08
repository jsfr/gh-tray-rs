# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.0.22] - 2026-12-08

### Added

- show PRs labelled stale in italics

## [0.0.21] - 2026-11-27

### Added

- tag stacked and auto-merge PRs in the menu

## [0.0.20] - 2026-11-25

### Fixed

- keep the menu order stable, newest PR first

## [0.0.19] - 2026-11-09

### Fixed

- stop a stuck gh call from freezing the menu

## [0.0.18] - 2026-11-05

### Added

- copy a link with ⌘-click instead of ⇧-click
- hide review PRs until a chosen change happens

## [0.0.17] - 2026-11-04

### Added

- show when a PR is queued to merge

## [0.0.16] - 2026-11-02

### Added

- hide draft PRs from the review list

## [0.0.15] - 2026-10-15

### Added

- group PRs by repo in the menu

## [0.0.14] - 2026-09-25

### Fixed

- use GitHub review decision for approval status

## [0.0.13] - 2026-09-24

### Added

- split PR state and review markers

## [0.0.12] - 2026-09-16

### Changed

- drop winit, imageproc, image and tracing-appender
- trim clap features and fix the cask zap path

## [0.0.11] - 2026-09-15

### Added

- copy a PR link with shift-click

## [0.0.10] - 2026-09-15

### Changed

- drop Windows support

### Fixed

- replace deprecated cask postflight with postflight_steps
- declare macos dependency and order cask stanzas

## [0.0.9] - 2026-05-06

### Fixed

- prepend Homebrew bin paths so GUI-launched app finds gh

## [0.0.8] - 2026-04-29

### Added

- restructure PR groups with assigned and review sections

## [0.0.7] - 2026-04-27

### CI

- codesign bundled .app with hardened runtime

## [0.0.6] - 2026-04-27

### Fixed

- skip re-exec when launched from .app bundle to preserve NSApplication context

## [0.0.5] - 2026-04-27

### Fixed

- strip quarantine attribute on cask install for macOS Tahoe
- re-exec via /usr/bin/env to avoid Tahoe ImageIO SIGBUS from adhoc-signed parents

## [0.0.4] - 2026-04-21

### Added

- add app icon assets and macOS Info.plist fragment
- configure cargo-bundle and add winres build-dep
- embed icon in Windows exe via winres
- replace homebrew formula with cask for .app distribution
- add cask updater script, remove formula updater
- add start menu shortcut to scoop manifest

### CI

- bundle macOS .app via cargo-bundle in release workflow
- commit cask path in update-packaging job

### Changed

- point packaging updater at cask

### Fixed

- regenerate icon as 8-bit and pre-build .icns for cargo-bundle

## [0.0.3] - 2026-04-20

### Added

- add scoop bucket manifest
- add homebrew formula
- add homebrew formula updater script
- add packaging updater script

### CI

- archive release binaries with sha256 sidecar
- auto-update scoop and homebrew manifests on release

## [0.0.2] - 2026-04-10

### Fixed

- hide from Dock on macOS and create tray icon after event loop init
- improve tray icon text centering and size using font metrics

## [0.0.1] - 2026-04-09

### Added

- initial project scaffold with dependencies
- add domain types (PullRequest, PullRequestGroup, CheckStatus, ReviewStatus)
- add configuration loading with JSON + env var overrides
- add GitHub client with GraphQL query and JSON parsing
- add demo mode with fake PR data
- add cross-platform dark/light theme detection
- add tray icon rendering and native menu building
- add logging setup with optional file output
- wire up main event loop with tray icon, polling, hotkey, and auto-launch

### CI

- add GitHub Actions workflows and project docs
- drop Ubuntu from CI matrix (app targets macOS/Windows only)
- add git-cliff changelog generation to release workflow

### Fixed

- unsafe extern block for Rust 2024 edition, CI fail-fast disabled


