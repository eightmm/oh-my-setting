# Compute fixture

A small project to try OMS's remote runs on: a dataset made from a seed, its preparation
on processors, and four CUDA kernels whose results are compared with the processor's.
It needs bash, g++ and, for the kernels, a GPU with `nvidia-smi` and `nvcc`. It downloads
nothing, and OMS does not depend on it. `tests/compute.sh` checks it in the gate, without the
kernels where there is no GPU, and says so.

| | |
|---|---|
| `run.sh dataset DIR VERSION [COUNT]` | writes a dataset: `raw.f32`, `VERSION`, and `manifest` with seed, count and SHA-256 |
| `run.sh prepare [COUNT]` | partitions, takes statistics, sorts, scales to [0, 1], writes a table and the numbers |
| `run.sh smoke` | the kernels on 2^20 numbers, 3 times each |
| `run.sh benchmark` | on 2^25 numbers, 20 times each after 3 to warm up; about 0.5 GB of GPU memory |
| `run.sh transfer [MB]` | files to fetch: a binary with its checksum, a table, a report |

Reports go to `out/$OMS_RUN/`, one JSON for each workload, with the fields that
[`oms bench --meta`](../../../docs/machines.md#comparing-runs) reads. The output ends with
the same numbers, as `matmul_gflops = 8780 GFLOP/s`.

| Workload | Metric | Accepted relative error |
|---|---|---|
| `vector_add` | `vector_add_gelem_s` | 0 |
| `reduction` | `reduction_gelem_s` | 1e-5 |
| `bandwidth` | `bandwidth_gb_s`, 10^9 bytes read plus written by a kernel; `driver_copy_gb_s` for `cudaMemcpy` | 0 |
| `matmul` | `matmul_gflops`, side 256 or 2048 | side × 2^-24, the bound for a sum of positive products |

The errors were set before the first run. A value that is missing, NaN or infinite fails too.
`kernel_ms` is the median by CUDA events, `wall_ms` all counted iterations by the processor's
clock. What `smoke` works on fits into the cache of many GPUs: it shows that the kernels are right, not how
fast the GPU is. The 134 MB of `benchmark`'s reduction do so on the largest too: more than the GPU's
memory can give is the speed of its cache. `gpu_busy_before_percent` tells whether something else was using the GPU: compare only
runs that had it to themselves, or say so. Compare the reported `input_bytes` with
`l2_cache_bytes`. To test larger inputs use `./run.sh dataset large 1 67108864` followed
by `OMS_DATASET=$PWD/large ./run.sh benchmark` for 256 MiB of input. The product still
uses two matrices of side 2048. What is not known is `null`.

**A run without a GPU fails.** The program holds no other way to a result, the memory for one
is NaN when the runs that count begin, and every launch is asked for its error. Build for the GPU at
hand, as `run.sh` does: with a CUDA toolkit newer than the driver, a build for the default
architecture starts, launches nothing and says so only to `cudaGetLastError`.

**Prepared numbers are kept** in `$OMS_SCRATCH/oms-compute` (`cache/` without it), under a hash
of the dataset's `VERSION` and `manifest`, the program (its sources, options and compiler) and
the settings. Every preparation checks the raw SHA-256 and checks both prepared files
against the hashes in the published manifest. A mismatch fails the run. A new entry
appears by directory rename after the CPU check. Concurrent writers verify whichever
copy won. Each GPU run removes its previous reports before compilation and publishes
new reports only when all four kernels pass.
