# Specification Quality Checklist: Standalone 3D Elementium

**Purpose**: Validate specification completeness and quality before proceeding to planning
**Created**: 2026-11-25
**Feature**: [spec.md](../spec.md)

## Content Quality

- [X] No implementation details (languages, frameworks, APIs)
- [X] Focused on user value and business needs
- [X] Written for non-technical stakeholders
- [X] All mandatory sections completed

## Requirement Completeness

- [ ] No [NEEDS CLARIFICATION] markers remain
- [X] Requirements are testable and unambiguous
- [X] Success criteria are measurable
- [X] Success criteria are technology-agnostic (no implementation details)
- [X] All acceptance scenarios are defined
- [X] Edge cases are identified
- [X] Scope is clearly bounded
- [X] Dependencies and assumptions identified

## Feature Readiness

- [X] All functional requirements have clear acceptance criteria
- [X] User scenarios cover primary flows
- [X] Feature meets measurable outcomes defined in Success Criteria
- [X] No implementation details leak into specification

## Notes

Two `[NEEDS CLARIFICATION]` markers remain, deliberately. The spec was written in a relayed
session with no one to answer them, so they go to Alison rather than being guessed:

- **FR-018**: is desktop screen sharing with audio needed on Windows and macOS in the
  first release, or Linux only?
- **FR-024**: does the rewrite live in this repository, replacing the current tree, or in a
  new repository with this one archived?

Run `/speckit-clarify` (or edit the spec) once they are answered, then tick the item above.

Deviations from the strict "no implementation details" rule, kept on purpose, matching the
house style of specs 005–008:

- **What is already true** names the crates, the directories to retire and backlog item M2.
  This is a rewrite that keeps some code and discards the rest, and the spec has to say
  which, or FR-002 and FR-003 cannot be checked.
- **FR-001, FR-012 and SC-001** name Element Web, Element Call, the Widget API, MatrixRTC
  and the Matrix SFU. These are the product dependencies being removed and the protocols
  being interoperated with — the *what*, not a choice of how.
- **Notes for `/speckit.plan`** records the rendering-stack candidates (Bevy, wgpu, OpenXR,
  the rejected Pharos stack) and matrix-rust-sdk. They are kept out of the requirements and
  appear only as input to planning.
- **FR-014 / SC-005** state the M2 outcome and a measurable threshold, not a root cause,
  because the cause is not yet established (constitution principle V).
