// Numbers, their references and the comparison. Nothing in this file knows of a GPU.
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <thread>
#include <vector>

[[noreturn]] inline void fail(const std::string &why) {
    std::fprintf(stderr, "FAILED: %s\n", why.c_str());
    std::exit(1);
}

// Splits [0, n) among as many threads as the computer has processors, 32 at most.
template <class F> void parallel(size_t n, F each) {
    size_t most = std::max(1u, std::thread::hardware_concurrency());
    size_t k = std::max<size_t>(1, std::min({most, n, size_t(32)}));
    std::vector<std::thread> all;
    for (size_t t = 0; t < k; t++) all.emplace_back([=] { each(n * t / k, n * (t + 1) / k); });
    for (auto &t : all) t.join();
}

// The i-th number of a seed (splitmix64), the same on every computer.
inline uint64_t mix(uint64_t seed, uint64_t i) {
    uint64_t z = seed + (i + 1) * 0x9e3779b97f4a7c15u;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9u;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebu;
    return z ^ (z >> 31);
}

inline std::vector<float> read_floats(const std::string &path) {
    FILE *f = std::fopen(path.c_str(), "rb");
    if (!f) fail("cannot read " + path);
    std::fseek(f, 0, SEEK_END);
    long bytes = std::ftell(f);
    std::rewind(f);
    std::vector<float> all(bytes / sizeof(float));
    if (bytes % sizeof(float) || std::fread(all.data(), 4, all.size(), f) != all.size())
        fail(path + " is cut off");
    std::fclose(f);
    return all;
}

template <class T> void write_all(const std::string &path, const std::vector<T> &all) {
    FILE *f = std::fopen(path.c_str(), "wb");
    if (!f || std::fwrite(all.data(), sizeof(T), all.size(), f) != all.size() || std::fclose(f))
        fail("cannot write " + path);
}

// a and b are n by n; the reference is computed in double.
inline std::vector<double> product(const float *a, const float *b, size_t n) {
    std::vector<double> c(n * n, 0.0);
    parallel(n, [&, a, b, n](size_t from, size_t to) {
        for (size_t i = from; i < to; i++)
            for (size_t k = 0; k < n; k++) {
                double x = a[i * n + k];
                for (size_t j = 0; j < n; j++) c[i * n + j] += x * b[k * n + j];
            }
    });
    return c;
}

inline double sum(const float *x, size_t n) {
    double all = 0;
    for (size_t i = 0; i < n; i++) all += x[i];
    return all;
}

// The largest relative error that is accepted, set before anything was measured.
// Rounding to nearest gives the first and the last one; for the product of positive
// numbers n * 2^-24 is the a-priori bound, whatever the order of the additions.
inline double tolerance(const std::string &workload, size_t n) {
    if (workload == "matmul") return double(n) * std::ldexp(1.0, -24);
    if (workload == "reduction") return 1e-5;
    return 0;
}

struct Errors {
    double abs = 0, rel = 0;
    size_t count = 0, nan = 0, inf = 0;
    bool valid(size_t expected, double most) const {
        return count == expected && !nan && !inf && rel <= most;
    }
};

template <class R> Errors compare(const std::vector<float> &got, R expected) {
    Errors e;
    for (size_t i = 0; i < got.size(); i++) {
        double want = expected(i), d = std::fabs(got[i] - want);
        if (!std::isfinite(want)) fail("a reference is no number");
        e.count++;
        if (std::isnan(got[i])) e.nan++;
        else if (std::isinf(got[i])) e.inf++;
        else {
            e.abs = std::max(e.abs, d);
            e.rel = std::max(e.rel, want == 0 ? (d == 0 ? 0 : HUGE_VAL) : d / std::fabs(want));
        }
    }
    return e;
}
