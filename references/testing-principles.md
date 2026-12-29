# Testing Principles

Source of truth for test strategy — used by `testing`, and by any skill that writes tests or fixes a bug. Tests are non-negotiable per `architecture-principles.md`; this file is the how.

**Not TDD.** Tests verify that real behavior works, written alongside or after the implementation — not a test-first, red-green-refactor discipline driving the design. Write the code, then write tests that confirm it actually does what it's supposed to, then run them for real. Don't write a failing test first and implement to satisfy it. A bug fix has one extra step: see Every Fixed Bug Gets a Test.

## Core Philosophy

Three principles guide every decision, in order of priority:

1. **Test behavior, not implementation** — tests assert what the code does, not how it does it. If a refactor changes internals but preserves behavior, zero tests should break. The exception is snapshot tests, which intentionally detect any output change.
2. **Pure functions first** — the highest-value tests are on pure functions. They're fast, deterministic, and easy to write. Extract logic from services into pure helpers specifically to make it testable (see `clean-code-principles.md`).
3. **Confidence over coverage** — 100% line coverage with shallow assertions is worse than 80% coverage with tests that actually catch bugs. Every test should exist because a failure would indicate a real problem.

## What to Test

### Always Test (high value, low cost)

- **Pure functions** — any function that takes inputs and returns outputs without side effects. These are the core of the test suite.
- **Algorithm output** — scheduling, sorting, scoring, conflict detection, or whatever business logic makes the app valuable.
- **Edge cases in domain logic** — zero values, empty inputs, boundary conditions, off-by-one scenarios.
- **Deterministic snapshots** — capture exact output for fixed inputs. When the algorithm changes, the snapshot breaks, forcing explicit acknowledgement.

### Test Selectively (moderate value, moderate cost)

- **Integration between pure functions** — run the full pipeline with realistic data to catch composition bugs.
- **Performance guardrails** — assert that operations complete within a time budget. Keep limits tight (3-5x observed time) so regressions are caught early.
- **Data transformation chains** — multi-step pipelines where an intermediate bug wouldn't show up in a unit test of any single step.

### Don't Test (low value, high cost)

- **Framework wiring** — decorators, module imports, DI registration. The framework tests this.
- **Database queries in isolation** — test the logic that uses query results, not the query itself.
- **Private methods directly** — if a private method needs its own tests, extract it to a pure helper.
- **Third-party library behavior** — don't test that a library function works.

## Extracting for Testability

The most impactful test strategy decision is **what to extract**. When logic is trapped inside a service method that depends on a database, DI container, or external state:

1. Identify the pure core — the part that takes data in and produces data out.
2. Extract it to a helpers file as an exported pure function.
3. Update the service to call the extracted function.
4. Test the pure function directly — no mocks needed.

This is always preferred over mocking. Mocks test that you called the right function with the right arguments. Pure function tests verify that the actual logic produces correct results.

## Test the Real Wiring

Pure-function tests prove the logic. They do not prove production ever reaches it.

- When behavior depends on who calls what and in which order — a hook a coordinator invokes, a handover between states, a handler registered for an event — at least one test goes in through the real entry point. A test that calls the hook directly passes even when production never calls it.
- This is your own wiring, not the framework's. "Don't test framework wiring" above still holds.
- A test must be able to fail. If the fixture already contains the expected output, or the assertion would hold for the old behavior too, it proves nothing. The same goes for a test that repeats a constant from the code, reads the source file instead of running it, or replaces the very part that can break with a fake that never does.
- Each item on the plan's risk list gets a test, or a stated reason it cannot have one.

## Every Fixed Bug Gets a Test

Wherever the bug was found: a report, your own build, a review, QA, a PR comment. Without a test, the next change can bring it back and nobody notices. If a test already failed because of the bug, that is its test. For the bug's own case this section wins over Don't Test above.

- **See it fail without the fix.** Run the test against the code as it was, or with the fix taken out in a scratch copy. It must fail because of the bug, then pass with the fix. Writing it before or after the fix are both fine; a test never seen failing is not proof.
- **Test the behavior that was wrong**, at the lowest level where the bug still shows. When an existing test should have caught it, strengthen that one.
- **Fix the cause, then look for the same mistake elsewhere.** In code this change wrote, fix it too. In older code, report it.
- **"It depends on timing" or "it is hard to trigger" is not a reason to skip.** Force it: make the failing call fail, or hold one step open while the other runs. Replacing that one call with a fake is fine here, and so is a small change that lets the test pass the fake in.
- **No tests in the project yet?** A bug fix alone is no reason to add a test framework. When the language or runtime ships a runner that needs no install, such as `node:test` or `unittest`, add one small test file with it.
- **When a test really is not possible**, because there is no usable runner for that kind of code or the failure could not be forced, say so in the report: the reason, what you tried, and how the fix was checked instead.

This is for wrong behavior. Typos, wording, naming and formatting need no test. A bug that is only visual is checked with a screenshot, unless the project already has visual tests.

**Never get to green by bending the test.** Do not delete, skip or loosen a test, lengthen its wait, or change what the app does, only to make it pass. A test changes when the request or the plan meant to change that behavior, or when the test itself is wrong; the report says which, and why. A side effect of your own fix is not a meant change; fix the code. Only when the request cannot be met without it does it become a decision, made the way the skill you are running makes product decisions, and reported.

## Test Structure

### File Organization

- Test files live next to the code they test: `foo.helpers.ts` → `foo.helpers.spec.ts`
- One spec file per helpers file. Algorithm tests get their own spec file.
- Snapshot files are auto-generated in `__snapshots__/` directories.
- Shared test utilities (factories, helpers) go in a common test-support location.

### Test File Layout

```
imports
factories / helpers (local to this file)
describe('functionName', () => {
    it('primary behavior', ...)
    it('edge case', ...)
    it('error case', ...)
})
// Next function...
```

### Naming

- Describe blocks: function name or feature area.
- Test names: `input condition → expected outcome` using arrow notation.
- Example: `'frozenDaysCount=0 → returns start of day'`.

### Factories

- Build domain objects with sensible defaults and surgical overrides.
- Only specify what matters for this test — e.g. `makeOperation(machineId, shiftId, { duration: 120 })`.
- Use a deterministic anchor date/seed for anything time- or randomness-dependent — same input, same result, every run.

## Snapshot Tests

### When to Use

- **Algorithm output** — capture the exact result for fixed inputs. If ordering logic changes, the snapshot breaks.
- **Generated structures** — anything with many interacting fields where a full-object diff catches subtle bugs a spot-check would miss.
- **Cascading state changes** — capture how a system responds when one upstream value changes.

### How to Use

1. Serialize results to a stable, readable format (strip non-serializable objects, use unix timestamps).
2. Call `expect(serialized).toMatchSnapshot()`.
3. First run auto-creates snapshot files. Subsequent runs compare against stored snapshots.
4. When a snapshot breaks, verify the change is intentional before updating it.

## Performance Tests

- Set limits at 3-5x the observed execution time. Tight enough to catch regressions, loose enough to avoid flakes. A slowdown nobody decided on is not a reason to set a new limit.
- Test increasing scale tiers, each with its own time budget.
- Performance tests assert completeness too — nothing silently dropped under load.
- Log actual execution time in test output for visibility.

## Test Tooling

- Use whatever the project's existing test runner is — don't introduce a second one.
- Snapshot testing via the runner's built-in matcher — auto-managed snapshot files.
- **No mocks** for pure function tests. If a test needs mocks, the code probably needs extraction instead (see `clean-code-principles.md`).
- Domain-specific assertion helpers for common invariants worth naming and reusing across test files.

## Collaboration with Clean Code

When a test plan identifies logic that is hard to test because it's trapped inside services (requires mocks, DI bootstrapping, or database setup), recommend extraction via **clean-code** — see `clean-code-principles.md`. Clean-code designs the extraction; testing designs the tests for the extracted pure functions.

## Test Plan Output Format

When producing a test plan, structure it as:

1. **Coverage gaps** — what's currently untested and why it matters.
2. **Extraction needed** — pure functions trapped in services that should be extracted for testability.
3. **Test cases** — grouped by function/feature, each with a one-line description of input → expected output.
4. **Snapshot candidates** — which outputs should be captured as deterministic snapshots.
5. **Files to create/modify** — table of spec files and source files affected.
6. **Implementation order** — sequence that builds on previous steps (extract → unit test → integration test → snapshot).
