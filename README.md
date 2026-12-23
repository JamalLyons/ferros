# Archive: Ferros v0.1 research (2026-12-22)

This branch holds only research files. It is never merged, and it is not Ferros source code: for that, use `trunk`.

Everything is in [`docs/reviews/2026-12-v0.1-research/`](docs/reviews/2026-12-v0.1-research/README.md). Read in this order:

1. [`readiness.md`](docs/reviews/2026-12-v0.1-research/readiness.md): the main report, with the verdict, gaps, plan and decisions.
2. [`reports/`](docs/reviews/2026-12-v0.1-research/reports/): one report per track, with the evidence.
3. [`spikes/`](docs/reviews/2026-12-v0.1-research/spikes/): prototypes for expressions (`B`), compiler facts (`C2`), Linux (`D`) and the Cargo runner (`runner`). Each of the first three has a README.
4. `matrix/` and `corpus/`: test scripts, small reproductions and results.

The prototypes are throwaway code, and their patches apply to commit `7128e489` on `trunk`, not to this branch. The findings describe Ferros `0.1.0-beta.3`; where they differ from the issues under [#1388](https://github.com/JamalLyons/ferros/issues/1388), the issues win.
