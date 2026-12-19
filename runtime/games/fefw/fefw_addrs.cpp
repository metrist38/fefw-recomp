// SPDX-License-Identifier: GPL-3.0-or-later
// Per-build main module offsets for Fire Emblem: Fortune's Weave (updates 131072 and 196608).
#include "fefw_addrs.h"

#include <atomic>
#include <cctype>
#include <cstring>

namespace nxrt::games::fefw {

namespace {

std::atomic<uint8_t> g_build{static_cast<uint8_t>(Build::V131072)};

bool ieq40(const char* a, const char* b) {
    if (!a || !b) return false;
    for (int i = 0; i < 40; ++i) {
        if (!a[i] || !b[i]) return false;
        if (std::tolower(static_cast<unsigned char>(a[i])) != std::tolower(static_cast<unsigned char>(b[i]))) return false;
    }
    return true;
}

constexpr Addrs kAddrs131072 = {
    /* camera_site */ 0xd39ca4,
    /* model_limit */ 0x1041b18,
    /* hub_radius */ 0x1041c54,
    /* file_budget */ 0x21a67a8,
    /* file_used */ 0x2206790,
    /* cloth_phase */ 0xa686ec,
    /* cloth_blend */ 0xa68738,
    /* cloth_damp */ 0xa687f4,
    /* cloth_wind */ 0xa68994,
    /* cloth_pull */ 0xa68a9c,
    /* quake_start */ 0x11ea5cc,
    /* quake_end */ 0x11eb084,
    /* text_step */ 0x115d330,
    /* illusion */ 0x112291c,
    /* look_at */ 0x10d7324,
    /* map_angle */ 0x133fb94,
    /* map_height */ 0x133feb8,
    /* map_timer */ 0xf3a968,
    /* substeps */ 0x14cf5dc,
    /* marquee_speed */ 0x16a8d6c,
    /* marquee_delay */ 0x16a8d78,
    /* marquee_lerp */ 0x16a8ef8,
    /* store_gameplay */ 0x7bf1c0,
    /* die_cb */ 0x1085350,
    /* unit_table_got */ 0x216b488,
    /* spine_manager */ 0x1940d60,
    /* cursor_tick */ 0x735020,
    /* world_to_screen_site */ 0xa7f148,
    /* move_site */ 0x735a1c,
    /* motion_site */ 0x73587c,
    /* gmap_gate_site */ 0x13417e0,
    /* gmap_move_site */ 0x134235c,
    /* gmap_spots */ 0x2209740,
    /* terrain_owner */ 0x220a328,
    /* input_got */ 0x216a4b0,
    /* graphics */ 0x21e60d8,
    /* time_manager */ 0x22a6130,
    /* step_choice */ 0x180ef44,
    /* cursor_step_x */ 0x7358b8,
    /* cursor_step_y */ 0x735934,
    /* movie_select */ 0x1906550,
    /* movie_count */ 0x1906634,
    /* configs */ 0x223e0b0,
    /* size_global */ 0x2243290,
    /* display_w */ 0x1abc2c0,
    /* camera_update */ 0xb51440,
    /* layout_load_proj_ret */ 0x1389e9c,
    /* marker_s2 */ 0xa7f148,
    /* edge_marker */ 0x18f38c0,
    /* spot_cull */ 0x156bf44,
    /* spot_cull2 */ 0x156c0fc,
    /* route_bounds */ 0x156d7fc,
    /* fx_ortho */ 0xb768d4,
    /* fx_scissor1 */ 0xb76bb0,
    /* fx_scissor2 */ 0xb76cfc,
    /* fx_end */ 0xb76d9c,
    /* stat_graph */ 0x17d90b0,
    /* dots_start */ 0x16bbe98,
    /* dots_end */ 0x16bcef8,
    /* lines_start */ 0x16bd704,
    /* lines_end */ 0x16bdfbc,
    /* movie_target */ 0x1904b5c,
    /* movie_draw */ 0x1904c20,
    /* crowd_budget */ {
        0x1042680, 0x1042898, 0x1042c20,
    },
    /* movk_off */ {
        0x107ead8, 0x1080498, 0x10804c8, 0x1084ee4, 0x1087654, 0x1089590,
        0x10896a4, 0x1089844, 0x1089a60, 0x10ad644, 0x1121a5c, 0x1121ab0,
        0x11271d8, 0x1128580, 0x1129e04, 0x113ed6c, 0x113edb4, 0xab248c,
        0xda1f48, 0x14cfdbc, 0xa687e4, 0x112bfc8, 0x112c010, 0x11e62c0,
        0x133fd18, 0x159b814, 0x16665e8, 0x17cc0e8, 0x17cea74, 0x17cee40,
        0x16a8ef8, 0x16a8f40, 0x17cf378, 0x17cf474,
    },
    /* turn_release */ {
        0x17cf3fc, 0x17cf444, 0x17cf540, 0x17cf580,
    },
    /* turn_angle */ {
        0x17cf418, 0x17cf498, 0x17cf55c, 0x17cf5a4,
    },
    /* markers_s1 */ {
        0xb81bfc, 0xd939cc, 0xd943c4, 0xd94528, 0xd94670, 0xd947b8,
        0xd94900, 0xd94a44, 0xd94b88, 0xd94ccc, 0x1912700, 0x19131ec,
    },
    /* route_x_tests */ {
        0x156df34, 0x156e674, 0x156f89c, 0x156f37c, 0x156f3b4, 0x156f3ec, 0x156f424,
        0x156f45c, 0x156f494, 0x156f4cc, 0x156f504, 0x156ffbc, 0x1570a98, 0x1383588,
    },
};

constexpr Addrs kAddrs196608 = {
    /* camera_site */ 0xd408c4,
    /* model_limit */ 0x1049898,
    /* hub_radius */ 0x10499d4,
    /* file_budget */ 0x21e67a8,
    /* file_used */ 0x2246790,
    /* cloth_phase */ 0xa6e6cc,
    /* cloth_blend */ 0xa6e718,
    /* cloth_damp */ 0xa6e7d4,
    /* cloth_wind */ 0xa6e974,
    /* cloth_pull */ 0xa6ea7c,
    /* quake_start */ 0x11f31ac,
    /* quake_end */ 0x11f3c64,
    /* text_step */ 0x1165ad0,
    /* illusion */ 0x112b07c,
    /* look_at */ 0x10df9c4,
    /* map_angle */ 0x1348994,
    /* map_height */ 0x1348cb8,
    /* map_timer */ 0xf41b88,
    /* substeps */ 0x14e96bc,
    /* marquee_speed */ 0x16c740c,
    /* marquee_delay */ 0x16c7418,
    /* marquee_lerp */ 0x16c7598,
    /* store_gameplay */ 0x7bf6e0,
    /* die_cb */ 0x108d8f0,
    /* unit_table_got */ 0x21b11b8,
    /* spine_manager */ 0x196ffe0,
    /* cursor_tick */ 0x735380,
    /* world_to_screen_site */ 0xa85128,
    /* move_site */ 0x735d7c,
    /* motion_site */ 0x735bdc,
    /* gmap_gate_site */ 0x134a5e0,
    /* gmap_move_site */ 0x134b15c,
    /* gmap_spots */ 0x2249740,
    /* terrain_owner */ 0x224a330,
    /* input_got */ 0x21b01d8,
    /* graphics */ 0x22260d8,
    /* time_manager */ 0x22e6ec0,
    /* step_choice */ 0x1838a24,
    /* cursor_step_x */ 0x735c18,
    /* cursor_step_y */ 0x735c94,
    /* movie_select */ 0x1935390,
    /* movie_count */ 0x1935474,
    /* configs */ 0x227e1e8,
    /* size_global */ 0x22833c8,
    /* display_w */ 0x1aed980,
    /* camera_update */ 0xb57800,
    /* layout_load_proj_ret */ 0x13939dc,
    /* marker_s2 */ 0xa85128,
    /* edge_marker */ 0x1922700,
    /* spot_cull */ 0x1586144,
    /* spot_cull2 */ 0x15862fc,
    /* route_bounds */ 0x15879fc,
    /* fx_ortho */ 0xb7cc94,
    /* fx_scissor1 */ 0xb7cf70,
    /* fx_scissor2 */ 0xb7d0bc,
    /* fx_end */ 0xb7d15c,
    /* stat_graph */ 0x17f8d30,
    /* dots_start */ 0x16da538,
    /* dots_end */ 0x16db598,
    /* lines_start */ 0x16dbda4,
    /* lines_end */ 0x16dc65c,
    /* movie_target */ 0x193399c,
    /* movie_draw */ 0x1933a60,
    /* crowd_budget */ {
        0x104a400, 0x104a618, 0x104a9a0,
    },
    /* movk_off */ {
        0x1087078, 0x1088a38, 0x1088a68, 0x108d484, 0x108fbf4, 0x1091b30,
        0x1091c44, 0x1091de4, 0x1092000, 0x10b5be4, 0x112a1bc, 0x112a210,
        0x112f938, 0x1130ce0, 0x1132564, 0x114750c, 0x1147554, 0xab846c,
        0xda8ce8, 0x14e9e9c, 0xa6e7c4, 0x1134728, 0x1134770, 0x11eee60,
        0x1348b18, 0x15b5a14, 0x16847c8, 0x17ebce8, 0x17ee674, 0x17eea40,
        0x16c7598, 0x16c75e0, 0x17eef78, 0x17ef074,
    },
    /* turn_release */ {
        0x17eeffc, 0x17ef044, 0x17ef140, 0x17ef180,
    },
    /* turn_angle */ {
        0x17ef018, 0x17ef098, 0x17ef15c, 0x17ef1a4,
    },
    /* markers_s1 */ {
        0xb87fbc, 0xd9a76c, 0xd9b164, 0xd9b2c8, 0xd9b410, 0xd9b558,
        0xd9b6a0, 0xd9b7e4, 0xd9b928, 0xd9ba6c, 0x1941540, 0x194202c,
    },
    /* route_x_tests */ {
        0x1588134, 0x1588874, 0x1589a9c, 0x158957c, 0x15895b4, 0x15895ec, 0x1589624,
        0x158965c, 0x1589694, 0x15896cc, 0x1589704, 0x158a1bc, 0x158ac98, 0x138cc68,
    },
};

}  // namespace

Build select_build_by_id(const char* hex_build_id) {
    Build b = Build::V131072;
    if (ieq40(hex_build_id, "bde67cf40e0fe77113188f3aa9d01dd545c6b536")) b = Build::V196608;
    g_build.store(static_cast<uint8_t>(b), std::memory_order_release);
    return b;
}

Build current_build() { return static_cast<Build>(g_build.load(std::memory_order_acquire)); }

const char* current_version() { return current_build() == Build::V196608 ? "196608" : "131072"; }

const char* current_romfs_files() { return current_build() == Build::V196608 ? "253086" : "252686"; }

const Addrs& addrs() { return current_build() == Build::V196608 ? kAddrs196608 : kAddrs131072; }

}  // namespace nxrt::games::fefw
