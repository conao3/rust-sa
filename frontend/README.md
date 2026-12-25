# rust-sa frontend

TanStack Start (React 19) single-page app that the `sa` binary embeds. The
repository [README](../README.md) describes the routes, the backend API and the
design choices.

Run these from the repository root:

```bash
pnpm -C frontend install   # dependencies
make -C frontend dev       # dev server at https://sa.localhost (needs portless)
make -C frontend codegen   # GraphQL types from schema.graphql and src/graphql/operations
make -C frontend lint      # tsc, oxlint, oxfmt --check and knip
make -C frontend fmt       # oxfmt --write
pnpm -C frontend test      # vitest
make dist                  # production build copied into src-tauri/dist
```

`make -C src-tauri schema` regenerates `schema.graphql` from the backend. Run
`make -C frontend codegen` after it.
