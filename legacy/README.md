# Legacy

`keeper-ts/` is the original TypeScript keeper (viem + Hono), frozen as of the switch to the Rust
keeper in `../keeper`. It is not built or deployed and will not be updated.

It still runs as-is if a host needs it, for example a sentinel that has not moved to the Rust binary:

```bash
cd legacy/keeper-ts && npm ci && npm run sentinel
```
