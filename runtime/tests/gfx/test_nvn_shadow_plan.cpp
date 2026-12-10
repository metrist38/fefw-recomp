// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests for compute shadow planning helpers (src/gfx/nvn/nvn_shadow_plan.h):
// exact (addr, size) keys, dirty-page span clamping, whole-page re-arm calculation,
// draw read-forwarding containment/alignment, page overlap, and LRU VRAM eviction.
#include <cstdint>
#include <unordered_set>
#include <vector>

#include "nvn_shadow_plan.h"
#include "test_framework.h"

NXTEST_GROUP(gfx_nvn_shadow_plan)

using nxrt::nvn::be::gpu::CpuReadHold;
using nxrt::nvn::be::gpu::PageRun;
using nxrt::nvn::be::gpu::PoolAddrRange;
using nxrt::nvn::be::gpu::ShadowDirtySpan;
using nxrt::nvn::be::gpu::ShadowEvictItem;
using nxrt::nvn::be::gpu::ShadowKey;
using nxrt::nvn::be::gpu::ShadowKeyHash;
using nxrt::nvn::be::gpu::cpu_read_expire;
using nxrt::nvn::be::gpu::cpu_read_record;
using nxrt::nvn::be::gpu::kCpuReadHoldPresents;
using nxrt::nvn::be::gpu::kCpuReadMaxHolds;
using nxrt::nvn::be::gpu::kCpuReadMaxRetries;
using nxrt::nvn::be::gpu::kCpuReadQuietResetPresents;
using nxrt::nvn::be::gpu::plan_rearm_runs;
using nxrt::nvn::be::gpu::plan_shadow_dirty_spans;
using nxrt::nvn::be::gpu::plan_shadow_evictions;
using nxrt::nvn::be::gpu::shadow_allow_copy_fill;
using nxrt::nvn::be::gpu::shadow_bytes_overlap;
using nxrt::nvn::be::gpu::shadow_pages_overlap;
using nxrt::nvn::be::gpu::shadow_range_servable;
using nxrt::nvn::be::gpu::shadow_whole_pages;
using nxrt::nvn::be::gpu::subtract_live_pool_ranges;

namespace {
constexpr uint64_t kPg = 4096;
constexpr uint64_t kMiB = 1ull << 20;
}  // namespace

NXTEST(shadow_key_distinguishes_addr_and_size) {
    ShadowKey a{0x7100001000ull, 4096};
    ShadowKey b{0x7100001000ull, 8192};
    ShadowKey c{0x7100002000ull, 4096};
    CHECK(a == a);
    CHECK(!(a == b));
    CHECK(!(a == c));
    std::unordered_set<ShadowKey, ShadowKeyHash> set;
    set.insert(a);
    set.insert(b);
    set.insert(c);
    CHECK_EQ(set.size(), size_t{3});
    CHECK(set.count(a) == 1);
    CHECK(set.count(b) == 1);
    CHECK(set.count(c) == 1);
}

NXTEST(dirty_spans_all_clean_and_all_dirty) {
    const uint64_t base = 0x1000000ull;
    std::vector<ShadowDirtySpan> spans;

    // Page-aligned 4-page buffer, all valid -> 0 spans.
    plan_shadow_dirty_spans(base + 2 * kPg, 4 * kPg, base, kPg, [](uint64_t) { return true; }, spans);
    CHECK(spans.empty());

    // Same buffer, all dirty -> 1 merged span covering the entire buffer.
    plan_shadow_dirty_spans(base + 2 * kPg, 4 * kPg, base, kPg, [](uint64_t) { return false; }, spans);
    CHECK_EQ(spans.size(), size_t{1});
    CHECK_EQ(spans[0].first_page, 2ull);
    CHECK_EQ(spans[0].page_count, 4ull);
    CHECK_EQ(spans[0].byte_offset, 0ull);
    CHECK_EQ(spans[0].byte_size, 4 * kPg);
}

NXTEST(dirty_spans_clamps_unaligned_boundaries_and_splits_runs) {
    const uint64_t base = 0x2000000ull;
    // Range starts 256 bytes into page 1 and ends 512 bytes into page 5:
    //   page 1: [256, 4096) -> 3840 bytes (dst offset 0)
    //   page 2: full 4096 bytes
    //   page 3: full 4096 bytes (valid -> skipped)
    //   page 4: full 4096 bytes
    //   page 5: [0, 512) -> 512 bytes
    const uint64_t addr = base + kPg + 256;
    const uint64_t size = 3840 + kPg + kPg + kPg + 512;
    std::vector<ShadowDirtySpan> spans;
    plan_shadow_dirty_spans(addr, size, base, kPg, [](uint64_t p) { return p == 3; }, spans);
    CHECK_EQ(spans.size(), size_t{2});

    // Run 0: pages 1..2 -> bytes [0, 3840 + 4096)
    CHECK_EQ(spans[0].first_page, 1ull);
    CHECK_EQ(spans[0].page_count, 2ull);
    CHECK_EQ(spans[0].byte_offset, 0ull);
    CHECK_EQ(spans[0].byte_size, 3840ull + kPg);

    // Run 1: pages 4..5 -> starts at offset (3840 + 4096 + 4096), length (4096 + 512)
    CHECK_EQ(spans[1].first_page, 4ull);
    CHECK_EQ(spans[1].page_count, 2ull);
    CHECK_EQ(spans[1].byte_offset, 3840ull + 2 * kPg);
    CHECK_EQ(spans[1].byte_size, kPg + 512ull);
    CHECK_EQ(spans[1].byte_offset + spans[1].byte_size, size);

    // Sub-page range wholly within one page: clamped to exact size.
    plan_shadow_dirty_spans(base + 128, 300, base, kPg, [](uint64_t) { return false; }, spans);
    CHECK_EQ(spans.size(), size_t{1});
    CHECK_EQ(spans[0].first_page, 0ull);
    CHECK_EQ(spans[0].page_count, 1ull);
    CHECK_EQ(spans[0].byte_offset, 0ull);
    CHECK_EQ(spans[0].byte_size, 300ull);
}

NXTEST(whole_pages_excludes_partial_boundary_pages) {
    uint64_t f = 0, e = 0;

    // Exact page-aligned range [8192, 20480): pages [2, 5).
    CHECK(shadow_whole_pages(2 * kPg, 3 * kPg, kPg, &f, &e));
    CHECK_EQ(f, 2ull);
    CHECK_EQ(e, 5ull);

    // Unaligned start & end spanning pages 1..5 -> only interior pages [2, 5) are wholly inside.
    CHECK(shadow_whole_pages(kPg + 64, 4 * kPg, kPg, &f, &e));
    CHECK_EQ(f, 2ull);
    CHECK_EQ(e, 5ull);

    // Unaligned start only -> excludes first page, includes last page.
    CHECK(shadow_whole_pages(kPg + 64, 2 * kPg - 64, kPg, &f, &e));
    CHECK_EQ(f, 2ull);
    CHECK_EQ(e, 3ull);

    // Range spanning 2 partial pages (no whole page inside) -> returns false.
    CHECK(!shadow_whole_pages(kPg - 512, 1024, kPg, &f, &e));
    CHECK_EQ(f, 1ull);
    CHECK_EQ(e, 1ull);

    // Sub-page range -> returns false.
    CHECK(!shadow_whole_pages(100, 500, kPg, &f, &e));
    CHECK(!shadow_whole_pages(0, 0, kPg, &f, &e));
}

NXTEST(range_servable_checks_containment_alignment_and_exact) {
    const uint64_t sh_addr = 0x4000000ull;
    const uint64_t sh_size = 65536;

    // Exact match passes all modes.
    CHECK(shadow_range_servable(sh_addr, sh_size, sh_addr, sh_size, 256, false));
    CHECK(shadow_range_servable(sh_addr, sh_size, sh_addr, sh_size, 256, true));

    // Aligned sub-range passes read-only, fails require_exact (writable draw SSBO).
    CHECK(shadow_range_servable(sh_addr, sh_size, sh_addr + 256, 1024, 256, false));
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr + 256, 1024, 256, true));

    // Unaligned relative offset fails UBO/SSBO alignment even if inside the shadow.
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr + 128, 1024, 256, false));
    CHECK(shadow_range_servable(sh_addr, sh_size, sh_addr + 128, 1024, 64, false));
    CHECK(shadow_range_servable(sh_addr, sh_size, sh_addr + 128, 1024, 1, false));

    // Non-power-of-two alignment (defensive path).
    CHECK(shadow_range_servable(sh_addr, sh_size, sh_addr + 48, 64, 24, false));
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr + 32, 64, 24, false));

    // Out of bounds (before start, past end, overflow) fails.
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr - 256, 512, 256, false));
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr + sh_size - 256, 512, 256, false));
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr, sh_size + 1, 1, false));
    CHECK(!shadow_range_servable(sh_addr, sh_size, sh_addr, 0, 1, false));
}

NXTEST(pages_overlap_handles_shared_boundary_pages) {
    // Disjoint byte ranges sharing page 0x1000 overlap at page granularity, but NOT at byte granularity.
    CHECK(shadow_pages_overlap(0x1000, 128, 0x1800, 128, kPg));
    CHECK(!shadow_bytes_overlap(0x1000, 128, 0x1800, 128));
    CHECK(!shadow_bytes_overlap(0x1000, 2048, 0x1800, 2048));
    CHECK(shadow_bytes_overlap(0x1000, 2049, 0x1800, 2048));
    // Adjacent page-aligned ranges [0x1000, 0x2000) and [0x2000, 0x3000) do not overlap.
    CHECK(!shadow_pages_overlap(0x1000, kPg, 0x2000, kPg, kPg));
    CHECK(!shadow_bytes_overlap(0x1000, kPg, 0x2000, kPg));
    // Overlapping by 1 byte into page 0x2000 overlaps.
    CHECK(shadow_pages_overlap(0x1000, kPg + 1, 0x2000, kPg, kPg));
    CHECK(shadow_bytes_overlap(0x1000, kPg + 1, 0x2000, kPg));
    // Zero-sized ranges never overlap.
    CHECK(!shadow_pages_overlap(0x1000, 0, 0x1000, kPg, kPg));
    CHECK(!shadow_bytes_overlap(0x1000, 0, 0x1000, kPg));
}

NXTEST(eviction_picks_lru_unpinned_and_respects_cap) {
    std::vector<ShadowEvictItem> items = {
        {ShadowKey{0x1000, 4 * kMiB}, 4 * kMiB, 100, false},  // oldest unpinned
        {ShadowKey{0x2000, 8 * kMiB}, 8 * kMiB, 50, true},    // oldest, but pinned -> must be skipped
        {ShadowKey{0x3000, 6 * kMiB}, 6 * kMiB, 200, false},  // second oldest unpinned
        {ShadowKey{0x4000, 2 * kMiB}, 2 * kMiB, 300, false},  // newest unpinned
    };
    const uint64_t live = (4 + 8 + 6 + 2) * kMiB;  // 20 MiB
    std::vector<ShadowKey> evict;

    // Uncapped (0) -> nothing evicted.
    CHECK(plan_shadow_evictions(live, 0, 16 * kMiB, items, evict));
    CHECK(evict.empty());

    // Already fits under 32 MiB cap -> nothing evicted.
    CHECK(plan_shadow_evictions(live, 32 * kMiB, 8 * kMiB, items, evict));
    CHECK(evict.empty());

    // Need 8 MiB under 20 MiB cap -> must free 8 MiB: evicts 4 MiB (serial 100) then 6 MiB (serial 200) = 10 MiB, skipping pinned 8 MiB.
    CHECK(plan_shadow_evictions(live, 20 * kMiB, 8 * kMiB, items, evict));
    CHECK_EQ(evict.size(), size_t{2});
    CHECK(evict[0] == (ShadowKey{0x1000, 4 * kMiB}));
    CHECK(evict[1] == (ShadowKey{0x3000, 6 * kMiB}));

    // Need 14 MiB under 20 MiB cap -> only 12 MiB is unpinned (8 MiB pinned), so cannot fit -> returns false.
    CHECK(!plan_shadow_evictions(live, 20 * kMiB, 14 * kMiB, items, evict));

    // Request larger than entire cap -> returns false immediately with empty list.
    CHECK(!plan_shadow_evictions(live, 10 * kMiB, 12 * kMiB, items, evict));
    CHECK(evict.empty());
}

NXTEST(allow_copy_fill_skips_small_non_atomic_bindings) {
    // Non-atomic bindings below threshold skip mirror_fill and g_shadows (zero-copy mirror binds only).
    CHECK(!shadow_allow_copy_fill(200, kPg, false));
    CHECK(!shadow_allow_copy_fill(kPg - 1, kPg, false));

    // Bindings at or above threshold always allow copy-fill / shadowing.
    CHECK(shadow_allow_copy_fill(kPg, kPg, false));
    CHECK(shadow_allow_copy_fill(16 * kPg, kPg, false));

    // Atomic bindings (e.g. exposure histograms) always allow copy-fill / shadowing regardless of size.
    CHECK(shadow_allow_copy_fill(64, kPg, true));
    CHECK(shadow_allow_copy_fill(200, kPg, true));

    // Threshold 0 enables copy-fill / shadowing for every size.
    CHECK(shadow_allow_copy_fill(1, 0, false));
    CHECK(shadow_allow_copy_fill(200, 0, false));
}

NXTEST(subtract_live_pool_ranges_protects_reused_addresses) {
    const uint64_t base = 0x7100000000ull;
    std::vector<PoolAddrRange> out;

    // No live overlaps: entire range returned unchanged.
    subtract_live_pool_ranges(base, 4 * kMiB, {}, out);
    CHECK_EQ(out.size(), size_t{1});
    CHECK_EQ(out[0].base, base);
    CHECK_EQ(out[0].size, 4 * kMiB);

    // Adjacent non-overlapping live pools at both edges: entire range still uncovered.
    subtract_live_pool_ranges(base, 4 * kMiB,
                              {{base - kMiB, kMiB}, {base + 4 * kMiB, kMiB}}, out);
    CHECK_EQ(out.size(), size_t{1});
    CHECK_EQ(out[0].base, base);
    CHECK_EQ(out[0].size, 4 * kMiB);

    // Exact or superset reuse by a newer live pool: nothing uncovered -> newer pool untouched.
    subtract_live_pool_ranges(base, 4 * kMiB, {{base, 4 * kMiB}}, out);
    CHECK(out.empty());
    subtract_live_pool_ranges(base, 4 * kMiB, {{base - kMiB, 6 * kMiB}}, out);
    CHECK(out.empty());

    // Partial overlaps (unsorted, overlapping live ranges) leave only the exact gaps.
    // Live covers [0.5, 1.5), [1.0, 2.0), and [3.0, 4.5) MiB -> uncovered: [0, 0.5) and [2.0, 3.0).
    subtract_live_pool_ranges(base, 4 * kMiB,
                              {{base + 3 * kMiB, 3 * kMiB / 2},
                               {base + kMiB, kMiB},
                               {base + kMiB / 2, kMiB},
                               {base, 0}},
                              out);
    CHECK_EQ(out.size(), size_t{2});
    CHECK_EQ(out[0].base, base);
    CHECK_EQ(out[0].size, kMiB / 2);
    CHECK_EQ(out[1].base, base + 2 * kMiB);
    CHECK_EQ(out[1].size, kMiB);

    // Middle hole only: live covers [1, 3) MiB -> uncovered: [0, 1) and [3, 4).
    subtract_live_pool_ranges(base, 4 * kMiB, {{base + kMiB, 2 * kMiB}}, out);
    CHECK_EQ(out.size(), size_t{2});
    CHECK_EQ(out[0].base, base);
    CHECK_EQ(out[0].size, kMiB);
    CHECK_EQ(out[1].base, base + 3 * kMiB);
    CHECK_EQ(out[1].size, kMiB);

    // Zero size returns empty.
    subtract_live_pool_ranges(base, 0, {{base, kMiB}}, out);
    CHECK(out.empty());
}

NXTEST(rearm_runs_splits_around_hot_and_banned_pages) {
    std::vector<PageRun> runs;

    // Empty / inverted ranges produce no runs.
    plan_rearm_runs(5, 5, [](uint64_t) { return true; }, runs);
    CHECK(runs.empty());
    plan_rearm_runs(8, 3, [](uint64_t) { return true; }, runs);
    CHECK(runs.empty());

    // All trackable -> one contiguous run.
    plan_rearm_runs(10, 20, [](uint64_t) { return true; }, runs);
    CHECK_EQ(runs.size(), size_t{1});
    CHECK_EQ(runs[0].first, 10ull);
    CHECK_EQ(runs[0].end, 20ull);

    // None trackable -> empty.
    plan_rearm_runs(10, 20, [](uint64_t) { return false; }, runs);
    CHECK(runs.empty());

    // Single hot page in the middle of a 1148-page (4.59 MiB) span splits into two cold runs instead of aborting.
    plan_rearm_runs(0, 1148, [](uint64_t p) { return p != 500; }, runs);
    CHECK_EQ(runs.size(), size_t{2});
    CHECK_EQ(runs[0].first, 0ull);
    CHECK_EQ(runs[0].end, 500ull);
    CHECK_EQ(runs[1].first, 501ull);
    CHECK_EQ(runs[1].end, 1148ull);

    // Hot/banned pages at both edges and interior.
    plan_rearm_runs(10, 20, [](uint64_t p) { return p != 10 && p != 13 && p != 14 && p != 19; }, runs);
    CHECK_EQ(runs.size(), size_t{2});
    CHECK_EQ(runs[0].first, 11ull);
    CHECK_EQ(runs[0].end, 13ull);
    CHECK_EQ(runs[1].first, 15ull);
    CHECK_EQ(runs[1].end, 19ull);
}

NXTEST(cpu_read_holds_expire_one_time_reads_and_backoff_repeated_reads) {
    std::vector<uint8_t> bits(2048, 0);
    auto set_bits = [&](uint64_t f, uint64_t l, bool on) {
        for (uint64_t p = f; p <= l; ++p) bits[static_cast<size_t>(p)] = on ? 1 : 0;
    };
    auto any_bit = [&](uint64_t f, uint64_t l) {
        for (uint64_t p = f; p <= l; ++p)
            if (bits[static_cast<size_t>(p)]) return true;
        return false;
    };

    std::vector<CpuReadHold> holds;

    // 1. One-time read of a 4.59 MiB range [0, 1147] at present 100.
    uint32_t next = cpu_read_record(holds, 0, 1147, 100, set_bits);
    CHECK_EQ(next, 100u + kCpuReadHoldPresents);
    CHECK(any_bit(0, 1147));
    CHECK_EQ(holds.size(), size_t{1});
    CHECK(holds[0].active);

    // Refresh while still active does NOT escalate retries.
    next = cpu_read_record(holds, 0, 1147, 200, set_bits);
    CHECK_EQ(next, 200u + kCpuReadHoldPresents);
    CHECK_EQ(holds[0].retries, uint8_t{0});

    // Before expiry -> still active.
    next = cpu_read_expire(holds, 200u + kCpuReadHoldPresents - 1, set_bits);
    CHECK(any_bit(0, 1147));
    CHECK(holds[0].active);

    // At expiry -> bits cleared, hold becomes inactive awaiting quiet reset.
    const uint32_t exp1 = 200u + kCpuReadHoldPresents;
    next = cpu_read_expire(holds, exp1, set_bits);
    CHECK(!any_bit(0, 1147));
    CHECK_EQ(holds.size(), size_t{1});
    CHECK(!holds[0].active);
    CHECK_EQ(next, exp1 + kCpuReadQuietResetPresents);

    // After quiet window with no further reads -> pruned completely.
    next = cpu_read_expire(holds, exp1 + kCpuReadQuietResetPresents, set_bits);
    CHECK(holds.empty());
    CHECK_EQ(next, UINT32_MAX);

    // 2. Genuine per-frame reader: consecutive re-reads after each expiry back off and become permanent.
    uint32_t now = 5000;
    next = cpu_read_record(holds, 10, 20, now, set_bits);
    CHECK_EQ(next, now + kCpuReadHoldPresents);
    for (uint8_t r = 1; r <= kCpuReadMaxRetries; ++r) {
        now = next;
        cpu_read_expire(holds, now, set_bits);
        CHECK(!any_bit(10, 20));
        now += 1;  // immediately re-read on the next frame
        next = cpu_read_record(holds, 10, 20, now, set_bits);
        CHECK(any_bit(10, 20));
        CHECK_EQ(holds[0].retries, r);
        if (r < kCpuReadMaxRetries) {
            CHECK_EQ(next, now + (kCpuReadHoldPresents << r));
        } else {
            CHECK_EQ(next, UINT32_MAX);
            CHECK_EQ(holds[0].until, UINT32_MAX);
        }
    }
    // Permanent hold never clears on future expires.
    next = cpu_read_expire(holds, 1000000u, set_bits);
    CHECK(any_bit(10, 20));
    CHECK_EQ(next, UINT32_MAX);
}

NXTEST(cpu_read_holds_preserve_overlapping_active_bits_and_cap_cleanly) {
    std::vector<uint8_t> bits(1024, 0);
    auto set_bits = [&](uint64_t f, uint64_t l, bool on) {
        for (uint64_t p = f; p <= l; ++p) bits[static_cast<size_t>(p)] = on ? 1 : 0;
    };

    // Overlapping holds A=[10,20] (expires at 700) and B=[15,25] (expires at 900).
    std::vector<CpuReadHold> holds;
    cpu_read_record(holds, 10, 20, 100, set_bits);
    cpu_read_record(holds, 15, 25, 300, set_bits);

    // At 700, A expires: 10..14 must clear, 15..25 must stay set!
    uint32_t next = cpu_read_expire(holds, 700, set_bits);
    for (uint64_t p = 10; p <= 14; ++p) CHECK_EQ(bits[static_cast<size_t>(p)], uint8_t{0});
    for (uint64_t p = 15; p <= 25; ++p) CHECK_EQ(bits[static_cast<size_t>(p)], uint8_t{1});
    CHECK_EQ(next, 900u);

    // At 900, B expires: all 10..25 must clear.
    cpu_read_expire(holds, 900, set_bits);
    for (uint64_t p = 10; p <= 25; ++p) CHECK_EQ(bits[static_cast<size_t>(p)], uint8_t{0});

    // Cap enforcement: > kCpuReadMaxHolds distinct sparse active ranges stay capped, never mark untouched
    // gap pages, preserve overlapping active holds on eviction, and leave zero orphaned bits on expiry.
    holds.clear();
    std::fill(bits.begin(), bits.end(), uint8_t{0});
    // Record an overlapping pair first: [0, 4] (expires soonest) and [2, 6] (expires last).
    cpu_read_record(holds, 0, 4, 900, set_bits);
    cpu_read_record(holds, 2, 6, 2000, set_bits);
    for (size_t i = 0; i < kCpuReadMaxHolds + 20; ++i) {
        const uint64_t pg = 10 + static_cast<uint64_t>(i * 2);
        cpu_read_record(holds, pg, pg, 1000 + static_cast<uint32_t>(i), set_bits);
        CHECK(holds.size() <= kCpuReadMaxHolds);
    }
    // [0, 4] was evicted first, clearing 0..1 while preserving [2, 6].
    CHECK_EQ(bits[0], uint8_t{0});
    CHECK_EQ(bits[1], uint8_t{0});
    for (uint64_t p = 2; p <= 6; ++p) CHECK_EQ(bits[static_cast<size_t>(p)], uint8_t{1});
    // Every odd gap page above 10 was never touched and must remain 0.
    for (size_t i = 0; i < kCpuReadMaxHolds + 20; ++i) {
        CHECK_EQ(bits[10 + i * 2 + 1], uint8_t{0});
    }
    cpu_read_expire(holds, 2000 + kCpuReadHoldPresents, set_bits);
    for (size_t i = 0; i < bits.size(); ++i) CHECK_EQ(bits[i], uint8_t{0});
}
