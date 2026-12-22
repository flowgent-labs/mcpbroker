# Reference review playbook

Use this when the task spans the repository or the user requests multiple complete passes. For an ordinary review, group the relevant lenses to fit the scope. For a requested full-pass audit, start each pass from the same full inventory, check its applicable evidence across both trees, and account for excluded or changed files. Use these questions to guide actual traversals and substantiate each pass with coverage.

For Git repositories, list tracked and relevant untracked paths from the working tree with `git ls-files --cached --others --exclude-standard`. Use the filesystem to confirm paths and read current files. Record the revision and working-tree scope when it matters to reproducibility. State exclusions such as generated output, dependency caches, binary artifacts, and credential material. Compare code, config, deployment, tests, and documentation before deciding which is authoritative.

## Review lenses

| Lens | Evidence to trace and decision to make |
| --- | --- |
| Repository layout | Map each top-level directory to its owner, audience, and lifecycle. Identify existing directories that can absorb related work. |
| Naming vocabulary | Compare package names, role names, directory names, filenames, and types. Check that terms describe the same responsibility across surfaces and that subsystem terms are distinct. |
| Build and workspace boundaries | Read manifests, build scripts, entry points, and dependency graphs. Separate jointly released components from clients and fixtures with independent release schedules. |
| Process startup | Follow CLI or service entry points to config, dependency construction, listeners, background work, and shutdown. Keep each process role legible. |
| Module visibility and dependencies | Check imports, exports, callers, and ownership of shared utilities. Keep shared modules independent of feature-specific implementations. |
| Domain and wire contracts | Find authoritative models, schemas, routes, generated artifacts, and clients. Carry stable public names across internal moves. Distinguish compatible renames from wire or data changes. |
| Configuration shape and consumption | Compare generic config blocks to their types, defaults, and runtime consumers. Where provider selection exists, check each branch reaches its implementation. Preserve target settings and defer credentials until their subsystem needs them. |
| Credentials and configuration precedence | Trace configuration loading, environment overrides, secret references, packaging, and workload projection. Compare names and responsibilities without reading credential values. |
| HTTP and management boundaries | Identify who owns transport, routing, handlers, health, metrics, tracing, and shutdown. Separate generic listener mechanics from protocol and business logic. |
| Persistence and migrations | Trace the domain repository to connection setup, version ordering, native dialect scripts, and the applied schema. Keep deployment-specific seed data and existing records under their intended ownership. |
| Shared state and caching | Identify who owns each key, TTL, and consistency requirement. Preserve the feature's state semantics when reusing a backend pattern. |
| Adapters, providers, and transports | Locate abstraction, concrete adapter, and composition root. Check what changes when an implementation is added and whether the boundary isolates that change. |
| Schemas, SDKs, and generators | Distinguish authoritative source, generated projection, public filename, and runtime version. Trace version changes through renderers, watchers, client integrations, and install commands. |
| Web and component federation | Trace application entry, data access, feature pages, shared UI, and Module Federation adapters. Keep public expose IDs and component contracts stable across moves. Treat UI federation and identity federation as separate concerns. |
| Deployment | Check image stages, asset origin, runtime paths, workload roles, RBAC or equivalents, and config injection. Ensure release artifacts can be built from a clean checkout. Keep fixture dependencies with fixtures. |
| Examples and use cases | Give examples a purposeful minimal workflow. Check that use-case names, service names, fixtures, and deploy paths describe the same scenario. |
| Test structure | Find the owner of each regression and the real entry point it exercises. Map tests to lifecycle, config, behavior, and public-contract changes as applicable. |
| E2E orchestration and evidence | Follow case registration through selection, setup, verification, cleanup, and reports. Reuse an existing runner and distinguish fixture coverage from live deployment evidence. |
| Build, CI, release, and interoperability | Follow the tested artifact through release packaging. Check pinned inputs, direct runtime dependencies, stable entry points, and separately shipped SDKs or images where they exist. |
| Documentation | Check the responsibilities of README, setup and deployment guides, architecture specs, and plans. Resolve moved paths and links and keep related language editions aligned. Tie verification claims to evidence. |

## Transfer decisions

- Adopt an observed pattern when the target has the same ownership problem. Adapt it when the target shares the purpose but has different protocols, deployment roles, or release boundaries. Keep a deliberate target decision when the reference convention does not fit it.
- Prefer names that tell a reader where a change belongs. A `server` entry can own a service's lifecycle, a `router` can compose transports, a `handler` can own an application operation, and a provider or store can own the backend-specific work. Use the project's existing vocabulary where it already communicates those boundaries.
- Align config shape and behavior together. Compare the declared option, parser or schema, runtime consumption, generated workload config, and example. Preserve an intentionally disabled provider even when the reference enables it.
- Use one public identity across source, generated artifacts, and consumers. For a custom resource, check authoring schema, rendered resource definition, controller watch identity, fixtures, and installation paths. For a federated Web component, check the exposed name, props, build outputs, and host integration independent of internal filenames.
- Keep docs at actionable layers. A README helps users find their entry point. A deployment guide describes running and operating the product. An architecture spec owns interfaces and constraints. A development plan records proposed changes and evidence still needed. Create directories and files when there is content with that responsibility.
