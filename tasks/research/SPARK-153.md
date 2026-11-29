# SPARK-153 — Cranelift migration investigation

Research date 2026-11-28. Scope and acceptance criteria are recorded in [Linear NEI-151](https://linear.app/neilwaddenpersonal/issue/NEI-151/spark-153-upgrade-cranelift-and-simplify-backend-optimization).

Make Cranelift the default home for low-level optimization in SPARK-153. The migration builds on Spark's existing Rust pin. The stack deletes the six per-function MIR passes as a group and removes the MIR inliner in its own slice. Range deforestation remains in Spark because it removes materializations across runtime calls and shows a measurable benefit.

## Upstream findings

**Dependency and toolchain.** Wasmtime's `v50.0.1` source pins all five Cranelift crates Spark uses to `0.137.1` and uses `target-lexicon 0.13.5`. The Cranelift codegen crate inherits the workspace's Rust `1.97.0` minimum. Spark already pins Rust `1.99.1`, which was active on this checkout, and CI installs from that pin. Align Spark's direct `target-lexicon` to the upstream `0.13` series because the target triple is a shared API type. Keep the supported toolchain and lock the exact dependency resolution in the migration. [Upstream workspace manifest](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/Cargo.toml#L225-L229), [version and target dependencies](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/Cargo.toml#L330-L366), [Cranelift codegen manifest](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/Cargo.toml#L1-L15), [Spark toolchain](../../rust-toolchain.toml), [Spark CI](../../.github/workflows/ci.yml)

**Builder APIs.** Memory flags supplied to instruction builders are `MemFlagsData`. `MemFlags` is a key into the function's interned flag table. Preserve the existing flags' meaning during this change. `FunctionBuilder::declare_var(ty)` returns the allocated `Variable`, so Spark can record the returned variable in its existing local map. [Memory flag definitions](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/ir/memflags.rs#L56-L70), [frontend variable allocation](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/frontend/src/frontend.rs#L417-L425)

**Object definition.** The module trait forwards `define_function` to `define_function_with_control_plane`. That object backend immediately calls `ctx.compile` and emits the resulting bytes and relocations. An explicit compile just before definition repeats code generation. Module error conversion retains the underlying `CodegenError` and drops the borrowed CLIF function from `CompileError`. Preserve Spark's function or helper context and failure detail using the context still available at the definition call site. [Module API and error conversion](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/module/src/module.rs), [object definition](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/object/src/backend.rs#L442-L475)

**Switch lowering.** The frontend groups contiguous keys into ranges, uses linear branches for small sets of ranges, and builds a binary search for larger sets. Dense ranges use jump tables. Keys are `u128` and are checked against the discriminator's unsigned range. Encode each MIR case as its low bits at the actual CLIF width, so `-1` in an `I8` becomes `255`. Deduplicate after encoding and preserve the first matching target from Spark's existing comparison order, because inserting the same key twice panics. Use the original default, including for an empty switch. Dense cases above `u32::MAX` with a 64-bit discriminator deserve a regression because the frontend subtracts the range base and checks the remaining index before narrowing it to a jump-table index. [Switch implementation](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/frontend/src/switch.rs#L8-L300), [Spark switch emitter](../../crates/spark_codegen/src/cranelift/emit_term.rs#L100)

**Integer division and remainder.** The tagged optimizer simplifies `/ 1`, `% 1`, and signed `% -1`. It has power-of-two rules and general nonzero constant rules for 32- and 64-bit operands. Signed division by zero and signed minimum divided by `-1` trap. Signed remainder by zero traps, while signed minimum remainder by `-1` yields zero. Use a dynamic dividend to test native lowering and a discarded trapping operation to verify that dead code elimination preserves the trap. Spark's backend already emits the four ordinary CLIF instructions. [Tagged arithmetic rules](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/opts/arithmetic.isle#L77-L170), [CLIF instruction semantics](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/meta/src/shared/instructions.rs#L1797-L1870), [Spark lowering](../../crates/spark_codegen/src/cranelift/emit_rvalue.rs#L748)

**Inlining.** `Context::inline` is an explicit pass outside `Context::compile`. The hook selects a body for a direct call and controls whether the pass visits calls inside the copied body. It requires a valid, legalized body with a signature exactly matching the caller's declaration. The tagged filetest caches function bodies by name, calls `inline`, and verifies the resulting CLIF before optional optimization. This provides a model for a direct-call prototype: cache eligible, verified bodies separately from object definition, key lookups by declared function identity, retain Spark's eligibility and recursion and growth limits, and use the real CLIF signature including hidden ABI parameters. Indirect closure calls remain outside the upstream pass. [Inline API and implementation](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/inline.rs#L1-L94), [Cranelift compile pipeline](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/context.rs#L131-L232), [tagged inliner filetest](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/filetests/src/test_inline.rs#L58-L145)

**Optimizer delegation.** The tagged e-graph rewrites conditional branches with known conditions and jump tables with known indices. Alias analysis forwards loads, removes provably idempotent stores, and removes overwritten stores when postdominance and observation checks permit it. Cranelift's optimizer works on the effects exposed by Spark's CLIF. Spark still lowers type layouts, lifetimes, ownership, and calls to its runtime. [Tagged branch rules](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/opts/skeleton.isle#L19-L46), [tagged alias analysis](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/alias_analysis.rs#L1-L68)

## What the Spark checkout changes about the ticket

The investigation used Spark `a04bfd4` on ARM64 macOS. The baseline workspace selected Cranelift `0.115.1`. A dependency-only bump in a temporary copy resolved all five requested crates at `0.137.1` and exposed 72 compile errors and 27 deprecation warnings, mostly repeated occurrences of the same API changes. The copy subsequently passed `cargo check --all-features --workspace` with the mechanical updates below. [Workspace manifest](../../Cargo.toml), [backend implementation](../../crates/spark_codegen/src/cranelift/), [CI commands](../../docs/compiler-architecture.md#development-checks)

| Migration surface | Change verified by the compile probe |
| --- | --- |
| Shared dependency types | The probe resolved `target-lexicon 0.13.6` and `object 0.40.0`. `ObjectModule` exposes the latter's Mach-O writer type, so keeping Spark's direct `object 0.36` produces a type mismatch. Match `Darwin(_)` and use `macho::Version::new(11, 0, 0)` for the existing deployment target and SDK. The driver also uses `object` to inspect native bytes in tests. |
| CLIF builders | Use `MemFlagsData::new()`, returned frontend variables, and `finalize(module.target_config())`, including the test-only builder in `emit_term.rs`. The two parameterized `jump` calls in `emit_iterable.rs` need `BlockArg::Value` via `.into()`. |
| Immediates | Migrate `iadd_imm`, `icmp_imm`, and `bxor_imm` to their explicit signed-immediate forms to preserve the old bit patterns and satisfy `-D warnings`. |
| Reproducible resolution | The baseline ignored `Cargo.lock`. The migration tracks it and uses locked resolution in CI. The Rust toolchain pin already meets the requirement. |

### Object definition and switch dispatch

Before the change, five paths explicitly compiled before defining the object function. These are ordinary functions, named-function thunks, closure environment destructors, collection element destructors, and collection element retain helpers. Collection equality already uses `define_function` alone. Both the `0.115.1` and `0.137.1` object backends compile unconditionally at definition, and both releases expose `Switch`. These facts allow independent verification of both changes. Preserve function or helper names and the underlying compilation error. Collection drop and retain helpers report named internal errors on failure. Ordinary functions, thunks, environment destructors, and collection equality report into `Diagnostics`. [Main backend](../../crates/spark_codegen/src/cranelift/mod.rs), [collection drop and retain](../../crates/spark_codegen/src/cranelift/drop_glue.rs#L399), [collection equality](../../crates/spark_codegen/src/cranelift/emit_equality.rs#L138), [0.115.1 object backend](https://github.com/bytecodealliance/wasmtime/blob/v28.0.1/cranelift/object/src/backend.rs#L327-L344), [0.115.1 Switch](https://github.com/bytecodealliance/wasmtime/blob/v28.0.1/cranelift/frontend/src/switch.rs)

Spark lowers source pattern dispatch into separate single-case MIR terminators. A frontend `Switch` replacement only changes the lowering of each individual terminator. It can optimize a multi-target terminator like async state dispatch, but a source `match` with many literals cannot prove that one dense or sparse multi-target `SwitchInt` lowers correctly. Use source-level driver fixtures for observable match/default behavior and a synthetic MIR regression through `spark_codegen` for multi-target cases. Include empty/default dispatch, width-normalized duplicate keys with different destinations, negative narrow keys, and dense cases with 64-bit values above `u32::MAX`. Integer-key validation currently checks block targets and operand references, so the backend must preserve first-match behavior after normalization. [MIR match lowering](../../crates/spark_mir/src/lower_pattern.rs#L25), [async dispatch](../../crates/spark_mir/src/async_transform.rs#L710), [MIR validation](../../crates/spark_mir/src/validate.rs#L372), [synthetic backend MIR tests](../../crates/spark_codegen/src/lib.rs#L598)

### How far to simplify MIR optimization

The third slice deletes `nop_elim`, `const_fold`, `divrem`, `simplify_cfg`, `dce`, and `copy_prop` together. Their pipeline interactions are a reason to test the deletion as a group. The emitter already ignores `Statement::Nop`. Cranelift can fold arithmetic and branches, reduce constant division, and eliminate dead SSA computations. Loads and stores generated from Spark places benefit where Cranelift can see their dependencies. The six module files contain roughly 1,240 lines before their test modules. Replace MIR-shape assertions about these passes with driver assertions only where they express a source-level contract. [MIR pass order](../../crates/spark_opt/src/lib.rs#L96), [Nop emission](../../crates/spark_codegen/src/cranelift/emit_stmt.rs), [MIR arithmetic](https://github.com/Neilerino/spark/blob/a04bfd4514ce77d921d8b8070862ceb415d6ab95/crates/spark_opt/src/divrem.rs), [MIR trap checks](https://github.com/Neilerino/spark/blob/a04bfd4514ce77d921d8b8070862ceb415d6ab95/crates/spark_opt/src/dce.rs#L74)

The fourth slice deletes the MIR inliner. The targeted tests passed with native direct and indirect calls. Removing it deletes about 530 lines before its test module and avoids building a second inlining pipeline. If a workload needs inlining, use `Context::inline` for direct calls, including ABI signature checks, a callee body cache, and recursion and growth limits. A hot captured closure would still need a separate devirtualization decision because its ordinary lowering uses an indirect call. The inliner deletion removes one of the two remapping implementations named in SPARK-077, leaving async remapping as the relevant code to reassess. [MIR inlining](https://github.com/Neilerino/spark/blob/a04bfd4514ce77d921d8b8070862ceb415d6ab95/crates/spark_opt/src/inline.rs), [closure call emission](../../crates/spark_codegen/src/cranelift/emit_term.rs#L1977), [Cranelift inline API](https://github.com/bytecodealliance/wasmtime/blob/v50.0.1/cranelift/codegen/src/inline.rs#L1-L94), [SPARK-077](https://linear.app/neilwaddenpersonal/issue/NEI-70/spark-077-unify-duplicated-mir-remap-functions-between-inliners-and)

The stack retains range deforestation. It replaces materialized lists and collection runtime calls with range arithmetic or range-aware runtime operations. The probe that disabled it made `parallel-sum` about 2.4× slower. If changing the language is preferable to keeping this pass, a lazy iterable range with explicit list materialization would move the choice into the data model and make the allocation visible at the call site. That would change the type and behavior of range expressions and needs its own design. [Range deforestation](../../crates/spark_opt/src/deforest.rs), [parallel-sum benchmark](../../lab/benchmarks/parallel-sum/main.spark)

### Removal probes on Cranelift 0.137.1

The temporary compiler used the same migrated backend and runtime for all comparisons. It skipped the six per-function passes, then additionally skipped the MIR inliner. Each configuration passed 20 targeted driver regressions, covering arithmetic traps, control flow, ranges, tagged arguments, closure capture and ownership, collections, async, and an external pointer call. The source-level arithmetic probe used dynamic dividends and constant divisors for `Int8` by 2, `Int16` by 4, and `Int` by 3 and −5. All three configurations produced the same signed results and Mach-O disassembly showed zero hardware divide instructions. The driver regression suite still checks discarded division and remainder traps. [Driver arithmetic tests](../../crates/spark_driver/tests/e2e.rs#L425)

| Workload | All MIR passes | Without the six per-function passes | Range deforestation only | Cranelift optimization only |
| --- | ---: | ---: | ---: | ---: |
| `prime-check` | 137.4 ms | 127.0 ms | 122.4 ms | 127.9 ms |
| `list-transform` | 48.3 ms | 47.9 ms | 47.2 ms | 58.4 ms |
| `parallel-sum` | 48.4 ms | 48.3 ms | 48.6 ms | 116.8 ms |

The timings are four alternating samples after warm-up on ARM64 macOS, using a debug-built runtime. Output matched across configurations. With range deforestation alone, objects were 224–264 bytes smaller than with every MIR pass enabled across the three workloads. A separate probe ran a 40-million-iteration loop that invokes a small arithmetic function. Median execution was about 139 ms with every pass and with range deforestation alone. Disassembly confirms that disabling the inliner leaves the direct call in the loop. [Benchmark sources](../../lab/benchmarks/)

## Local verification

- Baseline `spark_opt` tests passed (87). Both versions passed the `spark_codegen` crate tests (38 each) and seven targeted driver regressions covering signed division/remainder, runtime traps, closure capture, collection writes, async channels, and tagged arguments. The migrated workspace also passed `cargo clippy --all-features --workspace -- -D warnings`. [Driver regressions](../../crates/spark_driver/tests/e2e.rs)
- A separate dynamic-divisor probe exercised `Int` and `Int8` with both compiler modes. In both versions, `MIN / -1` exited with status 1, `MIN % -1` printed zero, `% 0` exited with status 1, and `MIN / 3` produced the expected truncated quotient.
- A linker wrapper copied Spark's temporary Mach-O object before linking. Both debug-built compilers used the same runtime, `--single-file`, and default MIR optimization. The migrated copy retained the explicit compile calls, existing switch emission, and every MIR pass. These sizes compare the dependency and API migration only. [Driver linker boundary](../../crates/spark_driver/src/main.rs#L772), [benchmark sources](../../lab/benchmarks/)

| Workload | 0.115.1 object bytes | 0.137.1 object bytes | Change |
| --- | ---: | ---: | ---: |
| `prime-check` | 34,208 | 31,608 | −7.6% |
| `list-transform` | 35,360 | 32,728 | −7.4% |
| `parallel-sum` | 34,288 | 31,696 | −7.6% |

The following ARM64 macOS timings are medians of five alternating samples after a warm-up, with matching program output. The build column includes the linker and both compilers used the debug profile. Build times moved in both directions. Execution time increased in this sample, most visibly for `parallel-sum`. A release-profile run that times compiler work separately from linking is needed to assess those differences.

| Workload | Baseline build (ms) | Migrated build (ms) | Baseline run (ms) | Migrated run (ms) |
| --- | ---: | ---: | ---: | ---: |
| `prime-check` | 542.4 | 526.8 | 471.2 | 477.6 |
| `list-transform` | 716.6 | 644.0 | 395.1 | 403.1 |
| `parallel-sum` | 674.4 | 716.5 | 405.5 | 450.7 |

The debug measurements above were taken from an API-only migration. The release measurements below compare the stack slices. They measure removal of the six per-function MIR passes as a group.

## Release measurements by slice

Measurements use Rust 1.99.1 release builds on ARM64 macOS and one shared release runtime archive. Each workload used alternating build order and seven measured samples after a warm-up. Compile time ends at entry to a linker wrapper, which also records raw object size. Execution time includes process startup. Program output matched across all five configurations. The release measurements share the local host with test activity, so small differences are exploratory. [Benchmark sources](../../lab/benchmarks/), [linker boundary](../../crates/spark_driver/src/main.rs#L772)

| Workload | Compiler | Compile to object (ms) | Object bytes | Run (ms) |
| --- | --- | ---: | ---: | ---: |
| `prime-check` | Baseline 0.115.1 | 59.10 | 34,208 | 385.81 |
| `prime-check` | API migration | 54.23 | 31,608 | 454.29 |
| `prime-check` | Single compile and Switch | 55.67 | 31,608 | 453.88 |
| `prime-check` | Six MIR passes removed | 58.04 | 31,680 | 407.26 |
| `prime-check` | MIR inliner removed | 51.63 | 31,384 | 452.58 |
| `list-transform` | Baseline 0.115.1 | 54.10 | 35,360 | 234.92 |
| `list-transform` | API migration | 60.56 | 32,728 | 242.69 |
| `list-transform` | Single compile and Switch | 59.81 | 32,744 | 237.62 |
| `list-transform` | Six MIR passes removed | 56.06 | 32,768 | 236.78 |
| `list-transform` | MIR inliner removed | 53.14 | 32,504 | 240.40 |
| `parallel-sum` | Baseline 0.115.1 | 59.93 | 34,288 | 247.21 |
| `parallel-sum` | API migration | 54.24 | 31,696 | 232.21 |
| `parallel-sum` | Single compile and Switch | 58.36 | 31,696 | 251.11 |
| `parallel-sum` | Six MIR passes removed | 51.11 | 31,728 | 237.25 |
| `parallel-sum` | MIR inliner removed | 54.32 | 31,464 | 239.55 |

Removing the inliner reduced the three lab objects by another 264–296 bytes. The direct-call and captured-closure probes each ran a 40-million-iteration arithmetic loop. The direct case uses an ordinary helper taking the accumulator and a runtime-derived salt. The closure captures that salt. Each iteration computes `(value * 11 + salt) % 100003` and prints the final accumulator after the loop. Median execution was 389.21 → 401.00 ms for the direct call and 392.04 → 383.22 ms for the closure. The prime workload was 11% slower than the preceding slice in this run and close to the API-only build. Wall times varied across repeated runs on the shared host. This sample supports keeping the simpler call path, with `Context::inline` available if a reproducible workload needs it.

The stack adds native checks for normalized duplicate, negative and narrow cases, large dense and sparse switches, empty switches and defaults. It tests arithmetic across widths with both compiler modes, including discarded traps. Linux CI runs for stacked targets.

### Reproduce the release measurements

Run from the repository root on ARM64 macOS with Rust 1.99.1, Python 3, and the Xcode command-line tools. The baseline revision predates the tracked Cargo lockfile, so Cargo resolves its dependencies at build time. The later builds use their committed lockfiles. The linker wrapper records its entry time and the raw object length, then invokes the system linker. The runner prints the workload, variant, median pre-link milliseconds, observed object bytes, median execution milliseconds, and program output.

```sh
set -eu
repo=$(git rev-parse --show-toplevel)
bench=$(mktemp -d "${TMPDIR:-/tmp}/spark-sp153-bench.XXXXXX")

build_compiler() {
    name=$1
    revision=$2
    shift 2
    mkdir "$bench/$name-src"
    git -C "$repo" archive "$revision" | tar -xf - -C "$bench/$name-src"
    (
        cd "$bench/$name-src"
        CARGO_TARGET_DIR="$bench/target" cargo build --release -j 3 "$@" -p spark_driver
    )
    cp "$bench/target/release/spark" "$bench/$name"
}

build_compiler baseline a04bfd4514ce77d921d8b8070862ceb415d6ab95 -p spark_runtime
build_compiler migrated 23d9e17483ac85b599ac7cd3d37a93a06ed3968e --locked -p spark_runtime
cp "$bench/target/release/libspark_runtime.a" "$bench/libspark_runtime.a"
build_compiler backend 9a3037c1593b4df40bbd27ec8fe0ee508df8d3a5 --locked
build_compiler scalar db55a4c637a2c81ac59c0945cd08dc000a42eee7 --locked
build_compiler final 3b9ea1be8f245603f9166f92a408b481eb41f4f2 --locked

cat > "$bench/capture.c" <<'C'
#include <stdint.h>
#include <time.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

int main(int argc, char **argv) {
    struct timespec clock;
    if (clock_gettime(CLOCK_MONOTONIC, &clock) != 0) return 2;
    uint64_t at_link = (uint64_t)clock.tv_sec * 1000000000 + clock.tv_nsec;
    struct stat object;
    if (argc < 2 || stat(argv[1], &object) != 0) return 2;
    FILE *data = fopen(getenv("SPARK_MEASURE_SAMPLE"), "w");
    if (!data) return 3;
    fprintf(data, "%llu %lld\n", (unsigned long long)at_link, (long long)object.st_size);
    fclose(data);
    execv("/usr/bin/cc", argv);
    return 4;
}
C
/usr/bin/cc -O2 "$bench/capture.c" -o "$bench/cc"

cat > "$bench/measure.py" <<'PYTHON'
from pathlib import Path
from statistics import median
from time import clock_gettime_ns, CLOCK_MONOTONIC
import os
import subprocess
import sys

root = Path(sys.argv[1]).resolve()
variants = sys.argv[2:]
hot = variants[0] == "--hot"
if hot:
    variants = variants[1:]
workdir = Path(__file__).resolve().parent
capture = workdir / "sample"
env = dict(os.environ, SPARK_RUNTIME_DIR=str(workdir),
           SPARK_MEASURE_SAMPLE=str(capture),
           PATH=str(workdir) + os.pathsep + os.environ["PATH"])
if hot:
    sources = {name: workdir / f"{name}.spark" for name in ("hot-direct", "hot-closure")}
else:
    sources = {name: root / "lab/benchmarks" / name / "main.spark"
               for name in ("prime-check", "list-transform", "parallel-sum")}
for workload, source in sources.items():
    samples = {variant: ([], [], set()) for variant in variants}
    outputs = set()
    for trial in range(8):
        for variant in variants if trial % 2 == 0 else reversed(variants):
            compiler = workdir / variant
            binary = workdir / "program"
            compile_start = clock_gettime_ns(CLOCK_MONOTONIC)
            subprocess.run([compiler, "build", "--single-file", source, "-o", binary],
                           env=env, capture_output=True, check=True, timeout=120)
            clock, size = map(int, capture.read_text().split())
            execute_start = clock_gettime_ns(CLOCK_MONOTONIC)
            result = subprocess.check_output([binary], timeout=120)
            assert 0 < clock - compile_start < 120_000_000_000, (clock, compile_start)
            executed_ms = (clock_gettime_ns(CLOCK_MONOTONIC) - execute_start) / 1e6
            outputs.add(result)
            if trial:
                compiles, executes, sizes = samples[variant]
                compiles.append((clock - compile_start) / 1e6)
                executes.append(executed_ms)
                sizes.add(size)
    assert len(outputs) == 1, outputs
    for variant, (compiles, executes, sizes) in samples.items():
        print(workload, variant, f"{median(compiles):.2f}",
              ",".join(str(size) for size in sorted(sizes)),
              f"{median(executes):.2f}", next(iter(outputs)).decode().strip(), flush=True)
PYTHON

python3 "$bench/measure.py" "$bench/baseline-src" baseline migrated backend scalar final
```

Run the two inlining probes in the same shell.

```sh
cat > "$bench/hot-direct.spark" <<'SPARK'
import spark.sys { args }

fn step(value: Int, salt: Int): Int { return (value * 11 + salt) % 100003 }

fn main(): Int {
    argv: List[String] = args()
    input: String = argv[1] ?? "xxxxx"
    salt: Int = input.len()
    value: Int! = salt
    counter: Int! = 0
    loop {
        if counter >= 40000000 { break }
        value = step(value, salt)
        counter = counter + 1
    }
    print(value)
    return 0
}
SPARK

cat > "$bench/hot-closure.spark" <<'SPARK'
import spark.sys { args }

fn main(): Int {
    argv: List[String] = args()
    input: String = argv[1] ?? "xxxxx"
    salt: Int = input.len()
    step: (Int): Int = fn(value: Int): Int { return (value * 11 + salt) % 100003 }
    value: Int! = salt
    counter: Int! = 0
    loop {
        if counter >= 40000000 { break }
        value = step(value)
        counter = counter + 1
    }
    print(value)
    return 0
}
SPARK

python3 "$bench/measure.py" "$bench/baseline-src" --hot scalar final
```
