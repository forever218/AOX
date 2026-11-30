# aox-sandbox

Sandbox contracts and fail-closed providers

`SandboxExecutionPolicy` is carried per call: mode, canonical workspace,
additional roots, session id, and requested read and network dimensions.
`SandboxProvider::confine` and `confine_stdio` must return wrapped argv or fail
closed. Structured runner-failure rules and the backend's denial dialect
classify outcomes, and `ConfinedArgv::unenforced` lists dimensions a partial
backend leaves open. A read or network restriction the backend cannot enforce
is `SandboxError::UnsupportedDimension`, so the call fails closed instead of
running unconfined.
