# Fyle lander

Static landing page for [Fyle](https://github.com/seridian-dev/fyle), published at
https://seridian-dev.github.io/fyle/. This branch has no history in common with `main` and holds no Fyle app code.

Next.js (App Router, TypeScript) with `output: "export"`, served under `/fyle`.

```sh
bun install
bun run dev      # http://localhost:3000/fyle
bun run build    # static site in out/
bun run test     # smoke test against out/ (run build first)
```

Pushing to `lander` runs `.github/workflows/deploy.yml`, which builds and publishes `out/` to the `gh-pages` branch.
Pages is configured to serve `gh-pages` from `/`.
