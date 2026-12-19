// SPDX-License-Identifier: GPL-3.0-or-later
// Per-build main module offsets for Fire Emblem: Fortune's Weave (updates 131072 and 196608).
#pragma once

#include <cstdint>

namespace nxrt::games::fefw {

enum class Build : uint8_t {
    V131072 = 0,   // update 1.1.0 (build ID DB93B0125F4850601D61C3EDDE012F8EB2ECFE77)
    V196608 = 1,   // update 1.2.0 (build ID BDE67CF40E0FE77113188F3AA9D01DD545C6B536)
};

// Select the active main build by its 40-char hex NSO build ID (case-insensitive). Unknown IDs default to V131072.
Build select_build_by_id(const char* hex_build_id);
Build current_build();
const char* current_version();       // "131072" or "196608"
const char* current_romfs_files();   // "252686" or "253086"

struct Addrs {
    uint64_t camera_site;
    uint64_t model_limit;
    uint64_t hub_radius;
    uint64_t file_budget;
    uint64_t file_used;
    uint64_t cloth_phase;
    uint64_t cloth_blend;
    uint64_t cloth_damp;
    uint64_t cloth_wind;
    uint64_t cloth_pull;
    uint64_t quake_start;
    uint64_t quake_end;
    uint64_t text_step;
    uint64_t illusion;
    uint64_t look_at;
    uint64_t map_angle;
    uint64_t map_height;
    uint64_t map_timer;
    uint64_t substeps;
    uint64_t marquee_speed;
    uint64_t marquee_delay;
    uint64_t marquee_lerp;
    uint64_t store_gameplay;
    uint64_t die_cb;
    uint64_t unit_table_got;
    uint64_t spine_manager;
    uint64_t cursor_tick;
    uint64_t world_to_screen_site;
    uint64_t move_site;
    uint64_t motion_site;
    uint64_t gmap_gate_site;
    uint64_t gmap_move_site;
    uint64_t gmap_spots;
    uint64_t terrain_owner;
    uint64_t input_got;
    uint64_t graphics;
    uint64_t time_manager;
    uint64_t step_choice;
    uint64_t cursor_step_x;
    uint64_t cursor_step_y;
    uint64_t movie_select;
    uint64_t movie_count;
    uint64_t configs;
    uint64_t size_global;
    uint64_t display_w;
    uint64_t camera_update;
    uint64_t layout_load_proj_ret;
    uint64_t marker_s2;
    uint64_t edge_marker;
    uint64_t spot_cull;
    uint64_t spot_cull2;
    uint64_t route_bounds;
    uint64_t fx_ortho;
    uint64_t fx_scissor1;
    uint64_t fx_scissor2;
    uint64_t fx_end;
    uint64_t stat_graph;
    uint64_t dots_start;
    uint64_t dots_end;
    uint64_t lines_start;
    uint64_t lines_end;
    uint64_t movie_target;
    uint64_t movie_draw;
    uint64_t crowd_budget[3];
    uint32_t movk_off[34];
    uint32_t turn_release[4];
    uint32_t turn_angle[4];
    uint64_t markers_s1[12];
    uint64_t route_x_tests[14];
};

const Addrs& addrs();

}  // namespace nxrt::games::fefw
