# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Versions

### [unreleased]

### [1.3.0] - 2026-12-18

#### Added

- **Confirmation of participation on Gold DAO** : Gold DAO SNS motion 428 pays a GOLDAO neuron its full share of the weekly OGY, ICP, WTN and GLDT rewards only while the neuron is confirmed for the current quarter. Gold DAO's rewards canister (`iyehc`) runs sns_rewards 1.2.0 since December 2026, with enforcement from 1 February 2027, 00:00 UTC; without a confirmation, a neuron's share falls to zero over 28 days, and what it loses is not paid back after a late confirmation. The daily job now reads the status of the controller's neurons from Gold DAO's rewards canister (`iyehc`, sns_rewards 1.2.0 and later) and calls `confirm_participation` whenever a confirmation made now would last longer than the current one. That happens once a quarter, when Gold DAO's 14-day confirmation window opens, so the confirmation never runs out. One call confirms all of the controller's neurons. ORIGYN's neurons follow the neuron that ORIGYN DAO chose with proposal 199, which is the "I chose the neuron I follow" case of the motion; by adopting this upgrade, ORIGYN DAO confirms that choice every quarter. The first run after this upgrade confirms all 40 neurons until 30 June 2027 (Gold DAO's launch rule for confirmations made before 1 April 2027); the next confirmation follows from 17 June 2027, when the window before the end of the second quarter opens. The check also runs when the sync with Gold DAO's SNS governance fails, because it only needs the neurons of the last successful sync. A failed call is reported and the next daily run tries again. The result of each check is in `/metrics` under `goldao_last_participation_check`.

### [1.2.1] - 2026-11-19

#### Fixed

- **Production build**: 1.2.0 (proposal 199) installed the integration-test build of the wasm instead of the production build: the deploy job took the integration-test build's file. This version installs the production build of the same code. That build had no test-only code, so the canister behaves the same.

### [1.2.0] - 2026-10-13

#### Added
- **Neuron policy** : The daily job now enforces a following and maturity policy on every managed GOLDAO neuron: topic-based following of the hand-voted neuron `7eac04f2...` on all seven topics (legacy per-function following is cleared) and auto-stake maturity switched on. 
- **Topic following types** : `SetFollowing`, `Topic`, `FolloweesForTopic`, `Followee` and `Neuron.topic_followees` added to the SNS governance API types, so `manage_sns_neuron` proposals can set topic following.

#### Fixed
- **Neuron maturity** : Disbursement skips neurons the controller is not allowed to disburse instead of failing on them every day.

### [1.1.4] - 2026-09-08

#### Fixed
- **Neuron maturity** : Set minimum disbursable maturity threshold (11 GOLDAO) to prevent governance errors.

### [1.1.3] - 2026-08-25

#### Added
- **Neuron maturity** : Added neuron maturity disbursement with the following rewards sending to the rewards destination

### [1.1.2] - 2026-07-23

#### Fixed
- **Rewards transfer** : Decoupled the rewards transfer logic from the claim rewards result

### [1.1.1] - 2026-05-11

#### Added
- **OGY rewards destination** : Added the reward destination subaccount

### [1.1.0] - 2026-05-07

#### Added
- **New tokens support** : Added support of ICP, WTN, OGY tokens when claiming rewards from GOLDAO neurons

### [1.0.0] - 2026-03-23

#### Description

This release introduces the SNS Neuron Controller canister, responsible for managing and operating neurons across multiple systems (both SNS and NNS). The canister supports neuron lifecycle operations, reward handling, and configuration management, providing a unified interface for interacting with different neuron types.
