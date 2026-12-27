# The union front cache in the default mode

Measured 2026-12-26 against `91359a19` on a 10-core Apple M4 (macOS).

The union front cache (notes/perf-union-inference.md) was on with `--fast` and off under Go-compatible history, which is
the default mode. No note records a wrong hit there; notes/perf-unionbuild-catchup.md calls it off "by policy". The store
rule does not depend on the history: a stored call created at most the union it returns, instantiated nothing and read
no state that can still change, so tsgo's next identical call returns the same union and does nothing else. The
inference memo and `template_literal_results` already run in the default mode on the same argument, so this cache now
does too. Under `--checkerAssignment go` as well.

## Numbers

Fat-LTO release builds with the same settings, interleaved after a warm-up. Instructions are single-threaded (median of
3), wall time and peak RSS use the default checkers (median of 7).

| project | instructions | wall | peak RSS |
| --- | ---: | ---: | ---: |
| lobehub | -3.08% | 4.85 -> 4.72 s | +0.47% |
| mikro-orm | -3.01% | 1.59 -> 1.55 s | +0.12% |
| mui-docs | -2.46% | 0.97 -> 0.94 s | +0.92% |
| supabase-studio | -2.37% | 1.17 -> 1.12 s | +0.42% |
| sentry | -2.29% | 1.83 -> 1.79 s | +0.91% |
| Compiler-Unions | -1.82% | 0.07 -> 0.07 s | +1.42% |
| vscode | -0.95% | 1.73 -> 1.68 s | +0.02% |

All 22 catalog projects retire fewer instructions (-0.17% to -3.08%, geomean -1.30%). Geomean wall -1.5%; one project
was slower (next-packages-next, 0.46 -> 0.47 s, with times read to 10 ms). Geomean peak RSS +0.32%, at most +1.42%
(Compiler-Unions, about 1 MB). Linux was not measured.

## Checks

- All 22 projects: output and exit status identical to `main` with one checker, with the default checkers and with `--fast
  --singleThreaded`; files, symbols, types and instantiations identical with one checker.
- `TSRS_UNION_CACHE=shadow` on the same projects (1.5 million checked hits on sentry alone) and on the conformance suite:
  no difference, no crash. Conformance with `--baselines all`: no failure.

## Not done

The indexed-access memo (`TSRS_IA_MEMO`) in the default mode: -0.23% geomean alone, no measurable gain on top of the
union cache. It stays off there.
