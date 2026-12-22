# Rust refactor checklist

Adapted from SigBot Core's `.agents/AGENTS.md` and `.agents/AGENTS_ZH.md`, especially its guidance on component boundaries, configuration, persistence, verification, and delivery. Apply these checks to changed Rust code and its affected contracts. Resolve conflicts using the target's explicit requirements and existing public contracts.

## Workspace and code

- [ ] Establish what owns each change before moving files. Keep dependencies one-way across role, domain, and shared infrastructure boundaries. Let entry points assemble services and own startup and shutdown. Keep domain logic with its owning component.
- [ ] Treat 800 code lines per production `src/**/*.rs` file as a hard ceiling, excluding comments and blank lines. Within that limit, cap domain route, handler, and storage modules at 500 code lines and dialect-specific domain repository adapters at 250. Reduce duplication or split by ownership when a file exceeds its budget. Preserve functionality and give each extracted module a meaningful name.
- [ ] Name Rust files in `snake_case` and types in `PascalCase`, using domain vocabulary and the target's established naming. Use types and their implementations for stateful behavior, resource ownership, and lifecycles. Use local pure helpers when their module already expresses ownership.
- [ ] Reuse established libraries and their protocol types. Prefer composition to duplicating state and fields. Introduce a provider trait or adapter boundary where there are genuinely interchangeable implementations, and keep provider selection in the composition layer.
- [ ] Separate repository contracts, their database implementations, and domain queries when these change for different reasons. Give each write and state transition one owner. Preserve migration ordering, persisted formats, atomicity, and retry behavior. Share dialect-independent code when it has one contract.
- [ ] Expose explicitly selected cache and storage providers through typed configuration. Give each option a real runtime consumer. Keep default, YAML, and environment precedence predictable. Resolve credential references at the owning boundary.
- [ ] Keep scheduling and dispatch focused on concurrency, locks, lifecycle, and invocation. Place business processing, retry policy, and idempotency with the owning service. Use trace propagation and low-cardinality metrics for operations that cross boundaries.

## Verification and delivery

- [ ] Place regression tests under the owning crate's test boundary. Mirror meaningful source responsibilities and exercise normal entry points, including failure, retries, and out-of-order transitions where applicable.
- [ ] Keep a single E2E entry point. Separate scenario registration, deployment, fixtures, verifiers, reports, and authorized cleanup. Distinguish mock, fixture, static, and real-runtime evidence. Use real browser interactions when browser behavior is in scope.
- [ ] Separate deployment roles, config, and credentials. For Helm deployments, keep component templates and configuration-driven rollout behavior with their owners. Build and verify from a clean tree. Keep runtime artifacts, fixtures, and temporary verification artifacts identifiable.
- [ ] Run applicable gates in the authorized order. Check structure and dependencies, then format and lint, unit and integration tests, configuration and deployment rendering, and finally E2E and cleanup. Synchronize affected code, configuration, migrations, deployment, and docs. Report deferred gates explicitly.

Use the target's workspace topology, dependency-injection model, trait naming, migration filenames, CI provider, and release workflow. SigBot's process-global registry, `IProvider` prefix, universal CRUD contract, broker-specific message fields, and required directory skeleton are project conventions. Transfer the underlying ownership and lifecycle rules to the target's interfaces.
