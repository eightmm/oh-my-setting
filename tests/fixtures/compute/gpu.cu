// Four CUDA workloads, each compared with the processor's own answer. There is no way
// to finish without a GPU: every call is checked, and the memory for a result holds
// NaN until a kernel that counts has written it.
#include "data.h"
#include <chrono>
#include <cuda_runtime.h>
#include <fstream>
#include <functional>
#include <sys/resource.h>

static void ok(cudaError_t e, const char *what) {
    if (e != cudaSuccess) fail(std::string(what) + ": " + cudaGetErrorString(e));
}
#define OK(call) ok(call, #call)

__global__ void add(const float *a, const float *b, float *c, size_t n) {
    size_t i = size_t(blockIdx.x) * blockDim.x + threadIdx.x;
    if (i < n) c[i] = a[i] + b[i];
}

const int TILE = 16;
__global__ void multiply(const float *a, const float *b, float *c, int n) {
    __shared__ float x[TILE][TILE], y[TILE][TILE];
    const int tx = threadIdx.x, ty = threadIdx.y;
    const int row = blockIdx.y * TILE + ty, col = blockIdx.x * TILE + tx;
    float s = 0;
    for (int t = 0; t < n; t += TILE) {
        x[ty][tx] = a[row * n + t + tx];
        y[ty][tx] = b[(t + ty) * n + col];
        __syncthreads();
        for (int k = 0; k < TILE; k++) s += x[ty][k] * y[k][tx];
        __syncthreads();
    }
    c[row * n + col] = s;
}

// A block adds WIDTH * DEPTH numbers to one.
const size_t WIDTH = 256, DEPTH = 16;
__global__ void reduce(const float *in, float *out, size_t n) {
    __shared__ float s[WIDTH];
    const size_t t = threadIdx.x;
    float v = 0;
    for (size_t k = 0; k < DEPTH; k++) {
        size_t i = (blockIdx.x * DEPTH + k) * WIDTH + t;
        if (i < n) v += in[i];
    }
    s[t] = v;
    for (size_t half = WIDTH / 2; half; half /= 2) {
        __syncthreads();
        if (t < half) s[t] += s[t + half];
    }
    if (t == 0) out[blockIdx.x] = s[0];
}

__global__ void copy(const float *in, float *out, size_t n) {
    size_t i = size_t(blockIdx.x) * blockDim.x + threadIdx.x;
    if (i < n) out[i] = in[i];
}

using Clock = std::chrono::steady_clock;
static double since(Clock::time_point t) {
    return std::chrono::duration<double, std::milli>(Clock::now() - t).count();
}

static size_t allocated = 0;
static float *room(size_t n) {
    float *p;
    size_t bytes = n * sizeof(float), free, all;
    OK(cudaMemGetInfo(&free, &all));
    // Others may be using this GPU: what they need to go on is not taken.
    if (free < bytes + (size_t(1) << 30)) fail("too little free memory on the GPU");
    OK(cudaMalloc(&p, bytes));
    OK(cudaMemset(p, 0xff, bytes)); // NaN
    allocated += bytes;
    return p;
}
static double upload_ms = 0; // with the memory for it
static float *upload(const float *from, size_t n) {
    const auto t = Clock::now();
    float *p = room(n);
    OK(cudaMemcpy(p, from, n * sizeof(float), cudaMemcpyHostToDevice));
    OK(cudaDeviceSynchronize());
    upload_ms += since(t);
    return p;
}

struct Times {
    std::vector<double> kernel; // each iteration, by the GPU's own clock, in ms
    double wall = 0;            // all of them together, by the processor's
    double median() const {
        const size_t n = kernel.size();
        return (kernel[(n - 1) / 2] + kernel[n / 2]) / 2;
    }
    double sd() const {
        double m = 0, s = 0;
        for (double k : kernel) m += k / double(kernel.size());
        for (double k : kernel) s += (k - m) * (k - m);
        return kernel.size() > 1 ? std::sqrt(s / double(kernel.size() - 1)) : 0;
    }
};

static Times repeat(int iterations, const std::function<void()> &launch) {
    cudaEvent_t begin, end;
    OK(cudaEventCreate(&begin));
    OK(cudaEventCreate(&end));
    Times t;
    auto once = [&] {
        float ms;
        OK(cudaEventRecord(begin));
        launch();
        // A launch tells of its failure only here.
        OK(cudaGetLastError());
        OK(cudaEventRecord(end));
        OK(cudaEventSynchronize(end));
        OK(cudaEventElapsedTime(&ms, begin, end));
        return double(ms);
    };
    auto from = Clock::now();
    for (int i = 0; i < iterations; i++) t.kernel.push_back(once());
    t.wall = since(from);
    std::sort(t.kernel.begin(), t.kernel.end());
    OK(cudaEventDestroy(begin));
    OK(cudaEventDestroy(end));
    return t;
}

static std::string text(const char *s) {
    if (!s || !*s) return "null";
    std::string all = "\"";
    for (; *s; s++) if (*s >= ' ' && *s != '"' && *s != '\\') all += *s;
    return all + "\"";
}
static std::string env(const char *name) { return text(std::getenv(name)); }
static std::string number(const char *name) {
    const char *s = std::getenv(name);
    return s && *s && std::string(s).find_first_not_of("0123456789") == std::string::npos ? s : "null";
}
static std::string processor() {
    std::ifstream f("/proc/cpuinfo");
    for (std::string l; std::getline(f, l);)
        if (l.rfind("model name", 0) == 0) return text(l.substr(l.find(':') + 2).c_str());
    return "null";
}

int main(int argc, char **argv) {
    if (argc != 5) fail("usage: gpu WORKLOAD smoke|benchmark NUMBERS REPORT.json");
    const std::string workload = argv[1], profile = argv[2];
    const bool brief = profile == "smoke";
    if (!brief && profile != "benchmark") fail("no such profile: " + profile);
    const int warmup = brief ? 1 : 3, iterations = brief ? 3 : 20;
    const auto started = Clock::now();
    const auto numbers = read_floats(argv[3]);
    const double read_ms = since(started);
    if (numbers.empty() || numbers.size() % 2) fail("the numbers are not two halves of one length");

    auto t = Clock::now();
    int visible = 0, runs = 0;
    OK(cudaGetDeviceCount(&visible));
    if (visible < 1) fail("no GPU");
    OK(cudaSetDevice(0));
    cudaDeviceProp gpu;
    OK(cudaGetDeviceProperties(&gpu, 0));
    OK(cudaDriverGetVersion(&runs));
    OK(cudaFree(nullptr));
    const double init_ms = since(t);

    size_t n = numbers.size() / 2, side = 0, expected = n;
    const float *a = numbers.data(), *b = a + n;
    std::string sizes = std::to_string(n), metric, unit;
    double work = 0, copy_ms = -1; // of one iteration, in the metric's unit times seconds
    float *out = nullptr;
    std::function<void()> launch;
    std::function<double(size_t)> want;
    if (workload == "vector_add") {
        float *x = upload(a, n), *y = upload(b, n);
        out = room(n);
        launch = [=] { add<<<unsigned((n + 255) / 256), 256>>>(x, y, out, n); };
        want = [=](size_t i) { return double(a[i] + b[i]); };
        metric = "vector_add_gelem_s", unit = "Gelem/s", work = double(n) / 1e9;
    } else if (workload == "matmul") {
        side = brief ? 256 : 2048;
        if (n < side * side) fail("too few numbers for this product");
        expected = side * side;
        float *x = upload(a, expected), *y = upload(b, expected);
        out = room(expected);
        const unsigned blocks = unsigned(side / TILE);
        launch = [=] { multiply<<<dim3(blocks, blocks), dim3(TILE, TILE)>>>(x, y, out, int(side)); };
        sizes = std::to_string(side), sizes += ", " + sizes + ", " + sizes;
        metric = "matmul_gflops", unit = "GFLOP/s", work = 2.0 * double(side) * double(expected) / 1e9;
    } else if (workload == "reduction") {
        n *= 2, expected = 1, sizes = std::to_string(n);
        const size_t each = WIDTH * DEPTH, blocks = (n + each - 1) / each;
        float *x = upload(a, n), *p = room(blocks), *q = room(blocks);
        out = room(1);
        launch = [=] {
            const float *from = x;
            float *to = p, *next = q;
            for (size_t left = n;;) {
                size_t into = (left + each - 1) / each;
                reduce<<<unsigned(into), unsigned(WIDTH)>>>(from, into == 1 ? out : to, left);
                if (into == 1) return;
                from = to, left = into;
                std::swap(to, next);
            }
        };
        const double all = sum(a, n);
        want = [=](size_t) { return all; };
        metric = "reduction_gelem_s", unit = "Gelem/s", work = double(n) / 1e9;
    } else if (workload == "bandwidth") {
        n *= 2, expected = n, sizes = std::to_string(n);
        float *x = upload(a, n), *y = room(n);
        out = room(n);
        // The driver's own copy goes first, and the kernel reads what it left.
        const auto driver = [=] {
            OK(cudaMemcpyAsync(y, x, n * sizeof(float), cudaMemcpyDeviceToDevice, 0));
        };
        repeat(warmup, driver);
        // A missing measured copy must not pass on the warm-up's data.
        OK(cudaMemset(y, 0xff, n * sizeof(float)));
        copy_ms = repeat(iterations, driver).median();
        launch = [=] { copy<<<unsigned((n + 255) / 256), 256>>>(y, out, n); };
        want = [=](size_t i) { return double(a[i]); };
        // What is read and what is written, in 10^9 bytes.
        metric = "bandwidth_gb_s", unit = "GB/s", work = 2.0 * double(n) * sizeof(float) / 1e9;
    } else fail("no such workload: " + workload);

    repeat(warmup, launch);
    // What is compared is of the runs that count, not of these.
    OK(cudaMemset(out, 0xff, expected * sizeof(float)));
    const Times times = repeat(iterations, launch);
    OK(cudaDeviceSynchronize());
    std::vector<float> got(expected, NAN);
    t = Clock::now();
    OK(cudaMemcpy(got.data(), out, expected * sizeof(float), cudaMemcpyDeviceToHost));
    const double download_ms = since(t);
    OK(cudaDeviceReset()); // gives everything back

    t = Clock::now();
    std::vector<double> reference;
    if (side) {
        reference = product(a, b, side);
        want = [&](size_t i) { return reference[i]; };
    }
    const Errors e = compare(got, want);
    const double check_ms = since(t), most = tolerance(workload, side);
    const bool valid = e.valid(expected, most);

    rusage used;
    getrusage(RUSAGE_SELF, &used);
    const double ms = times.median(), value = work / (ms / 1e3);
    FILE *f = std::fopen(argv[4], "w");
    if (!f) fail("cannot write the report");
    std::fprintf(f, "{\n  \"workload\": \"%s\", \"backend\": \"cuda\", \"profile\": \"%s\",\n",
                 workload.c_str(), profile.c_str());
    std::fprintf(f, "  \"status\": \"%s\", \"validated\": %s,\n", valid ? "complete" : "failed",
                 valid ? "true" : "false");
    std::fprintf(f, "  \"dimensions\": [%s], \"warmup\": %d, \"iterations\": %d,\n", sizes.c_str(),
                 warmup, iterations);
    std::fprintf(f, "  \"metrics\": {\n    \"%s\": %.6g,\n", metric.c_str(), value);
    if (copy_ms > 0) std::fprintf(f, "    \"driver_copy_gb_s\": %.6g,\n", work / (copy_ms / 1e3));
    std::fprintf(f, "    \"kernel_ms\": %.6g, \"kernel_ms_min\": %.6g, \"kernel_ms_max\": %.6g, "
                 "\"kernel_ms_sd\": %.6g,\n", ms, times.kernel.front(), times.kernel.back(), times.sd());
    std::fprintf(f, "    \"wall_ms\": %.6g, \"read_ms\": %.6g, \"init_ms\": %.6g, \"upload_ms\": %.6g, "
                 "\"download_ms\": %.6g, \"check_ms\": %.6g, \"total_ms\": %.6g, \"build_ms\": %s,\n",
                 times.wall, read_ms, init_ms, upload_ms, download_ms, check_ms, since(started),
                 number("BUILD_MS").c_str());
    std::fprintf(f, "    \"device_allocated_mb\": %.6g, \"host_peak_mb\": %.6g\n  },\n",
                 double(allocated) / 1e6, double(used.ru_maxrss) * 1024 / 1e6);
    std::fprintf(f, "  \"error\": {\"max_abs\": %.6g, \"max_rel\": %.6g, \"tolerance\": %.6g, "
                 "\"nan\": %zu, \"inf\": %zu, \"count\": %zu, \"expected\": %zu},\n",
                 std::isinf(e.abs) ? -1 : e.abs, std::isinf(e.rel) ? -1 : e.rel, most, e.nan, e.inf,
                 e.count, expected);
    std::fprintf(f, "  \"dataset\": {\"name\": %s, \"version\": %s, \"fingerprint\": %s},\n",
                 env("DATASET").c_str(), env("DATASET_VERSION").c_str(), env("FINGERPRINT").c_str());
    std::fprintf(f, "  \"hardware\": {\"gpu_model\": %s, \"gpu_count\": 1, \"gpus_visible\": %d, "
                 "\"gpu_busy_before_percent\": %s, \"compute_capability\": \"%d.%d\", \"cpu_model\": %s},\n",
                 text(gpu.name).c_str(), visible, number("BUSY").c_str(), gpu.major, gpu.minor,
                 processor().c_str());
    std::fprintf(f, "  \"l2_cache_bytes\": %d, \"input_bytes\": %zu,\n",
                 gpu.l2CacheSize, numbers.size() * sizeof(float));
    std::fprintf(f, "  \"runtime\": {\"cuda\": \"%d.%d\", \"driver_runs\": \"%d.%d\", \"driver\": %s, "
                 "\"precision\": \"float32\"},\n", CUDART_VERSION / 1000, CUDART_VERSION / 10 % 100,
                 runs / 1000, runs / 10 % 100, env("DRIVER").c_str());
    std::fprintf(f, "  \"configuration\": {\"seed\": %s}\n}\n", number("SEED").c_str());
    if (std::fclose(f)) fail("cannot write the report");
    if (!valid) fail(workload + " differs from the reference: see " + argv[4]);
    std::printf("%s: %s, %zu values equal the reference within %.2g (largest relative error %.2g)\n",
                workload.c_str(), gpu.name, expected, most, e.rel);
    std::printf("kernel %.4g ms, median of %d after %d to warm up\n%s = %.6g %s\n", ms, iterations,
                warmup, metric.c_str(), value, unit.c_str());
}
