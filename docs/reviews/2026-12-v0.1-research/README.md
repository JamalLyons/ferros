# v0.1 readiness research (2026-12-22)

The research behind epic [#1388](https://github.com/JamalLyons/ferros/issues/1388). It is a historical record: nothing here is built, tested or maintained, and the issues win where they differ. It ran against Ferros `0.1.0-beta.3` and commit `7128e489`.

| Path | What it is |
|---|---|
| [`readiness.md`](readiness.md) | The report: verdict, gaps, plan and decisions |
| [`reports/`](reports/) | One report per research track, and the red-team review |

Two parts became commands of this repository, `just corpus` and `just generated-check` ([#1404](https://github.com/JamalLyons/ferros/issues/1404)), and their scripts (`corpus/`, `matrix/fuzz/`) were removed here. Those scripts, the prototypes (`spikes/`) and the other compiler experiments (the rest of `matrix/`) are on the branch [`archive/v0.1-research`](https://github.com/JamalLyons/ferros/tree/archive/v0.1-research/docs/reviews/2026-12-v0.1-research), which is never merged. Paths in the reports that are missing here are there, and its README says how to run them.

## Left out

Neither place has the build output, compiler dumps, project clones, downloaded web pages or raw Ferros and LLDB transcripts that some reports cite as `logs/...`. The transcripts print the memory of live programs, so they do not belong in a public repository; the drivers write them again.
