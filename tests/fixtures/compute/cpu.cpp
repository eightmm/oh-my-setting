// The work of a CPU server: makes a dataset, prepares it, and checks the references.
#include "data.h"
#include <sys/stat.h>

using Words = std::vector<std::string>;

struct Group {
    std::vector<float> values;
    double mean = 0, sd = 0;
    size_t id = 0;
};

// Raw numbers between -50 and 150; the spread repeats every 16 of them.
static void generate(const std::string &to, uint64_t seed, size_t n) {
    std::vector<float> all(n);
    parallel(n, [&](size_t from, size_t to) {
        for (size_t i = from; i < to; i++) {
            double u = double(mix(seed, i) >> 40) * std::ldexp(1.0, -24);
            all[i] = float(50 + (u - 0.5) * 200 * double(i % 16 + 1) / 16);
        }
    });
    write_all(to, all);
}

// Partitions, takes statistics, sorts, aggregates and scales to [0, 1].
static void prepare(const std::string &from, const std::string &to, size_t parts) {
    auto raw = read_floats(from);
    if (!parts || raw.size() < parts) fail("too few numbers");
    std::vector<Group> groups(parts);
    parallel(parts, [&](size_t first, size_t last) {
        for (size_t g = first; g < last; g++) {
            Group &own = groups[g];
            own.id = g;
            double square = 0;
            for (size_t i = g; i < raw.size(); i += parts) own.values.push_back(raw[i]);
            for (float v : own.values) own.mean += v;
            own.mean /= double(own.values.size());
            for (float v : own.values) square += (v - own.mean) * (v - own.mean);
            own.sd = std::sqrt(square / double(own.values.size()));
            std::sort(own.values.begin(), own.values.end());
        }
    });
    float low = HUGE_VALF, high = -HUGE_VALF;
    size_t count = 0;
    for (auto &g : groups) {
        if (!(g.values.front() <= g.values.back())) fail("a value is not a number");
        low = std::min(low, g.values.front()), high = std::max(high, g.values.back());
        count += g.values.size();
    }
    if (count != raw.size() || !(low < high)) fail("the groups do not add up");
    parallel(raw.size(), [&](size_t first, size_t last) {
        for (size_t i = first; i < last; i++) raw[i] = (raw[i] - low) / (high - low);
    });
    write_all(to + "/numbers.f32", raw);
    std::sort(groups.begin(), groups.end(), [](auto &a, auto &b) { return a.sd < b.sd; });
    FILE *csv = std::fopen((to + "/groups.csv").c_str(), "w");
    if (!csv) fail("cannot write the table");
    std::fprintf(csv, "group,count,mean,sd,min,median,max\n");
    for (auto &g : groups)
        std::fprintf(csv, "%zu,%zu,%.6g,%.6g,%.6g,%.6g,%.6g\n", g.id, g.values.size(), g.mean,
                     g.sd, g.values.front(), g.values[g.values.size() / 2], g.values.back());
    if (std::fclose(csv)) fail("cannot write the table");
}

// Reads back what `prepare` wrote; only what passes becomes a cache entry.
static void check(const std::string &from, const std::string &raw) {
    auto all = read_floats(from + "/numbers.f32");
    struct stat was;
    if (stat(raw.c_str(), &was) || size_t(was.st_size) != all.size() * sizeof(float))
        fail("the prepared numbers are not as many as the raw ones");
    auto [low, high] = std::minmax_element(all.begin(), all.end());
    for (float v : all)
        if (!(v >= 0 && v <= 1)) fail("a prepared number is outside [0, 1]");
    if (*low != 0 || *high != 1) fail("the prepared numbers are not scaled");
}

// The comparison itself must notice what a broken GPU run would leave.
static void self_test() {
    const size_t n = 48;
    std::vector<float> a(n * n), b(n * n), c(n * n);
    for (size_t i = 0; i < n * n; i++) a[i] = float(mix(1, i) >> 40), b[i] = float(mix(2, i) >> 40);
    auto want = product(a.data(), b.data(), n);
    for (size_t i = 0; i < n; i++)
        for (size_t j = 0; j < n; j++) {
            float s = 0;
            for (size_t k = 0; k < n; k++) s += a[i * n + k] * b[k * n + j];
            c[i * n + j] = s;
        }
    double most = tolerance("matmul", n);
    auto verdict = [&] { return compare(c, [&](size_t i) { return want[i]; }).valid(n * n, most); };
    if (!verdict()) fail("a right product was refused");
    auto right = c;
    c[7] *= 1.0001f;
    if (verdict()) fail("a wrong value was accepted");
    c = right, c[7] = NAN;
    if (verdict()) fail("a NaN was accepted");
    c = right, c[7] = INFINITY;
    if (verdict()) fail("an infinity was accepted");
    c = right, c.pop_back();
    if (verdict()) fail("a missing value was accepted");
    c.assign(n * n, 0);
    if (verdict()) fail("zeros, as of a kernel that never ran, were accepted");
}

int main(int argc, char **argv) {
    const Words arg(argv + 1, argv + argc);
    const std::string what = arg.empty() ? "" : arg[0];
    if (what == "generate" && arg.size() == 4) generate(arg[1], std::stoull(arg[2]), std::stoull(arg[3]));
    else if (what == "prepare" && arg.size() == 4) prepare(arg[1], arg[2], std::stoull(arg[3]));
    else if (what == "check" && arg.size() == 3) check(arg[1], arg[2]);
    else if (what == "self-test") self_test();
    else fail("usage: generate FILE SEED N | prepare FILE DIR PARTS | check DIR FILE | self-test");
}
