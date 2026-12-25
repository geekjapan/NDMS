// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)

static NotaTrackInfo info(const NotaEngine *e, int32_t id) {
    NotaTrackInfo out;
    for (int32_t i = 0; i < nota_engine_track_count(e); i++) {
        if (nota_engine_get_track_info(e, i, &out) && out.id == id) return out;
    }
    assert(!"missing track");
    return (NotaTrackInfo){0};
}

static int alive(const NotaEngine *e, int32_t id) {
    NotaTrackInfo out;
    for (int32_t i = 0; i < nota_engine_track_count(e); i++) {
        if (nota_engine_get_track_info(e, i, &out) && out.id == id) return 1;
    }
    return 0;
}

static void device_identity(void) {
    NotaEngine *e = nota_engine_create();
    assert(e);
    int32_t track = nota_engine_add_audio_track(e);
    int32_t rack = nota_track_add_builtin_device(e, track, 5);
    assert(rack == 0);
    int64_t rack_id = nota_track_device_id(e, track, rack);
    assert(rack_id > 0 && (uint64_t)rack_id == nota_routing_object_id(e, track, -1, -1, 1, rack));
    assert(nota_track_device_id(e, track, 1) == 0);

    int64_t chain = nota_rackdev_chain_id(e, track, rack, 0);
    assert(chain > 0 && (uint64_t)chain == nota_routing_object_id(e, track, rack, 0, 3, -1));
    assert(nota_rackdev_chain_id(e, track, rack, 1) == 0);
    assert(nota_rackdev_add_chain_device(e, track, rack, 0, 0) == 0);
    assert(nota_rackdev_add_chain_device(e, track, rack, 0, 0) == 1);
    uint64_t a = nota_routing_object_id(e, track, rack, 0, 1, 0);
    uint64_t b = nota_routing_object_id(e, track, rack, 0, 1, 1);
    assert(a > 0 && b > 0 && a != b);
    assert(nota_rackdev_move_chain_device(e, track, rack, 0, 0, 1) == 1);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 0) == b);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 1) == a);
    assert(nota_engine_undo(e) == NOTA_OK);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 0) == a);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 1) == b);
    assert(nota_rackdev_remove_chain_device(e, track, rack, 0, 0) == 1);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 0) == b);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 1) == 0);
    assert(nota_rackdev_add_chain_device(e, track, rack, 0, 0) == 1);
    assert(nota_routing_object_id(e, track, rack, 0, 1, 1) != a);
    assert(nota_rackdev_chain_id(e, track, rack, 0) == chain);

    int32_t peer = nota_engine_add_audio_track(e);
    assert(peer > 0);
    assert(nota_track_add_builtin_device(e, track, 0) == 1);
    assert(nota_track_add_builtin_device(e, track, 0) == 2);
    int64_t first_eq = nota_track_device_id(e, track, 1);
    int64_t second_eq = nota_track_device_id(e, track, 2);
    assert(first_eq > 0 && second_eq > 0 && first_eq != second_eq);
    const uint64_t before_noop = nota_engine_edit_count(e);
    assert(nota_track_move_device(e, track, 1, 1) == NOTA_OK);
    assert(nota_engine_edit_count(e) == before_noop);
    assert(nota_track_duplicate_device(e, track, 1) == 2);
    int64_t copied_eq = nota_track_device_id(e, track, 2);
    assert(copied_eq > 0 && copied_eq != first_eq && copied_eq != second_eq);
    assert(nota_track_device_id(e, track, 3) == second_eq);
    assert(nota_track_transfer_device(e, track, 0, 2, peer, 0, 0, NULL) == 0);
    assert(nota_track_device_id(e, peer, 0) == copied_eq);
    assert(nota_track_device_id(e, track, 2) == second_eq);
    assert(nota_engine_undo(e) == NOTA_OK);
    assert(nota_track_device_id(e, peer, 0) == 0);
    assert(nota_track_device_id(e, track, 2) == copied_eq);
    assert(nota_track_wrap_device_in_rack(e, track, 2) == 2);
    int64_t enclosing = nota_track_device_id(e, track, 2);
    assert(enclosing > 0 && enclosing != copied_eq);
    assert(nota_routing_object_id(e, track, 2, 0, 1, 0) == (uint64_t)copied_eq);
    assert(nota_track_unwrap_rack(e, track, 2) == 1);
    assert(nota_track_device_id(e, track, 2) == copied_eq);

    int32_t synth = nota_engine_add_instrument_track(e);
    int64_t instrument = nota_track_instrument_id(e, synth);
    assert(instrument > 0 && (uint64_t)instrument == nota_routing_object_id(e, synth, -1, -1, 0, -1));
    assert(nota_track_instrument_id(e, track) == 0);
    CALL(nota_track_instrument_id);
    CALL(nota_track_device_id);
    CALL(nota_rackdev_chain_id);
    nota_engine_destroy(e);
}

int main(void) {
    device_identity();
    NotaEngine *e = nota_engine_create();
    assert(e);
    int32_t first = nota_engine_add_audio_track(e);
    int32_t second = nota_engine_add_audio_track(e);
    assert(first > 0 && second > first);
    uint64_t identity = nota_routing_object_id(e, first, -1, -1, 4, -1);
    assert(identity != 0 && identity != nota_routing_object_id(e, second, -1, -1, 4, -1));
    assert(nota_routing_object_id(e, first, -1, -2, 4, -1) == 0);

    int32_t group = nota_engine_add_group_track(e);
    assert(group > second && info(e, group).type == 3);
    CALL(nota_engine_add_group_track);
    assert(nota_engine_set_track_group(e, first, group) == NOTA_OK);
    assert(nota_engine_set_track_group(e, group, first) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_track_group(e, first, group) == NOTA_OK && info(e, first).group_id == group);
    CALL(nota_engine_set_track_group);
    assert(nota_engine_move_track(e, group, 0) == NOTA_OK);
    NotaTrackInfo at_zero;
    assert(nota_engine_get_track_info(e, 0, &at_zero) && at_zero.id == group);
    assert(info(e, first).group_id == group);
    assert(nota_routing_object_id(e, first, -1, -1, 4, -1) == identity);
    CALL(nota_engine_move_track);

    assert(nota_track_set_color(e, first, 8) == NOTA_OK);
    assert(nota_track_set_color(e, -5, 9) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_get_color(e, first) == 8 && nota_track_get_color(e, -5) == -1);
    CALL(nota_track_set_color);
    CALL(nota_track_get_color);
    assert(nota_track_set_piano_fold(e, first, 1) == NOTA_OK);
    assert(nota_track_get_piano_fold(e, first) == 1 && nota_track_get_piano_fold(e, -3) == -1);
    CALL(nota_track_set_piano_fold);
    CALL(nota_track_get_piano_fold);
    assert(nota_track_set_edit_link(e, first, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_set_edit_link(e, group, 1) == NOTA_OK);
    assert(nota_track_get_edit_link(e, group) == 1 && nota_track_get_edit_link(e, first) == 0);
    CALL(nota_track_set_edit_link);
    CALL(nota_track_get_edit_link);
    assert(nota_track_set_cue(e, first, 1) == NOTA_OK && nota_track_get_cue(e, first) == 1);
    assert(nota_track_set_cue(e, first, 0) == NOTA_OK && nota_track_get_cue(e, first) == 0);
    assert(nota_track_get_cue(e, -1) == -1 && nota_track_set_cue(e, -1, 1) == NOTA_ERR_INVALID_ARG);
    CALL(nota_track_set_cue);
    CALL(nota_track_get_cue);

    int32_t ret = nota_engine_add_return_track(e);
    int32_t ret2 = nota_engine_add_return_track(e);
    assert(ret > group && ret2 > ret && nota_engine_return_track_count(e) == 2);
    assert(nota_track_return_index(e, ret) == 0 && nota_track_return_index(e, ret2) == 1);
    assert(nota_track_return_index(e, first) == -1);
    assert(nota_engine_move_track(e, ret, 0) == NOTA_ERR_INVALID_ARG);
    CALL(nota_engine_add_return_track);
    CALL(nota_engine_return_track_count);
    CALL(nota_track_return_index);
    assert(nota_track_set_send(e, first, 0, -0.25f) == NOTA_OK);
    assert(nota_track_get_send(e, first, 0) == -0.25f);
    assert(nota_track_get_send(e, first, -1) == 0.0f);
    CALL(nota_track_set_send);
    CALL(nota_track_get_send);
    int32_t targets[] = {ret, ret2};
    float sends[] = {0.5f, 0.25f};
    assert(nota_track_set_send_connections(e, first, targets, sends, 2) == NOTA_OK);
    assert(nota_track_get_send(e, first, 0) == 0.5f && nota_track_get_send(e, first, 1) == 0.25f);
    int32_t bad[] = {ret, ret};
    assert(nota_track_set_send_connections(e, first, bad, sends, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_set_send_connections(e, ret, targets, sends, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_set_send_connections(e, first, NULL, sends, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_get_send(e, first, 0) == 0.5f && nota_track_get_send(e, first, 1) == 0.25f);
    CALL(nota_track_set_send_connections);

    int32_t compressor = nota_track_add_builtin_device(e, first, 1);
    assert(compressor == 0);
    assert(nota_routing_sidechain_kind(e, first, -1, -1, 1, compressor) == 1);
    assert(nota_routing_sidechain_kind(e, first, -1, -1, 1, 99) == 0);
    CALL(nota_routing_sidechain_kind);
    assert(nota_routing_set_sidechain(e, first, -1, -1, 1, compressor, second, -1, 1, 6.0f, 0.5f) == 0);
    assert(nota_routing_set_sidechain(e, first, -1, -1, 1, compressor, second, -1, 2, 6.0f, 0.5f) == -1);
    int32_t source, part, pre;
    float gain, mix;
    assert(nota_routing_sidechain(e, first, -1, -1, 1, compressor, &source, &part, &pre, &gain, &mix) == 1);
    assert(source == second && part == -1 && pre == 1 && gain == 6.0f && mix == 0.5f);
    assert(nota_routing_sidechain(e, first, -1, -1, 1, 99, NULL, NULL, NULL, NULL, NULL) == 0);
    CALL(nota_routing_set_sidechain);
    CALL(nota_routing_sidechain);

    assert(nota_track_set_mute_before_solo(e, first, 1) == NOTA_OK);
    int32_t duplicate = nota_engine_duplicate_track(e, first);
    assert(nota_track_get_mute_before_solo(e, duplicate) == 1);
    assert(duplicate > ret2 && info(e, duplicate).group_id == group && nota_track_get_color(e, duplicate) == 8);
    assert(nota_engine_duplicate_track(e, ret) == -1);
    CALL(nota_engine_duplicate_track);
    int32_t blank = nota_engine_add_track_like(e, first);
    assert(blank > duplicate && info(e, blank).group_id == -1 && info(e, blank).clip_count == 0);
    assert(nota_track_get_color(e, blank) == -1 && nota_engine_add_track_like(e, group) == -1);
    CALL(nota_engine_add_track_like);
    int32_t copies[3] = {0};
    assert(nota_engine_duplicate_tracks(e, &group, 1, copies, 3) == 3);
    assert(info(e, copies[0]).type == 3 && info(e, copies[1]).group_id == copies[0] && info(e, copies[2]).group_id == copies[0]);
    assert(nota_engine_duplicate_tracks(e, NULL, 1, copies, 3) == -1);
    CALL(nota_engine_duplicate_tracks);
    assert(nota_engine_remove_tracks(e, copies, 1) == NOTA_OK);
    for (int i = 0; i < 3; i++) assert(!alive(e, copies[i]));
    assert(nota_engine_remove_tracks(e, NULL, 1) == NOTA_ERR_INVALID_ARG);
    CALL(nota_engine_remove_tracks);

    assert(nota_track_has_clipboard(e) == 0 && nota_track_paste(e) == -1);
    assert(nota_track_copy(e, first) == NOTA_OK && nota_track_has_clipboard(e) == 1);
    assert(nota_track_set_color(e, first, 6) == NOTA_OK);
    int32_t pasted = nota_track_paste(e);
    assert(pasted > blank && nota_track_get_color(e, pasted) == 8 && info(e, pasted).group_id == -1);
    assert(nota_track_get_mute_before_solo(e, pasted) == 1);
    CALL(nota_track_copy);
    CALL(nota_track_paste);
    CALL(nota_track_has_clipboard);
    assert(nota_track_copy_many(e, &group, 1) == NOTA_OK);
    assert(nota_track_copy_many(e, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_paste_after(e, -1, copies, 3) == 3);
    assert(info(e, copies[0]).type == 3 && info(e, copies[1]).group_id == copies[0]);
    CALL(nota_track_copy_many);
    CALL(nota_track_paste_after);

    int32_t pair[] = {second, blank};
    int32_t grouped = nota_engine_create_group(e, pair, 2);
    assert(grouped > 0 && info(e, second).group_id == grouped && info(e, blank).group_id == grouped);
    assert(nota_engine_create_group(e, NULL, 2) == -1);
    CALL(nota_engine_create_group);
    assert(nota_engine_ungroup(e, grouped) == NOTA_OK && info(e, second).group_id == -1);
    assert(nota_engine_ungroup(e, second) == NOTA_ERR_INVALID_ARG);
    CALL(nota_engine_ungroup);

    assert(nota_engine_remove_tracks(e, &ret, 1) == NOTA_OK);
    assert(nota_track_return_index(e, ret2) == 0 && nota_track_get_send(e, first, 0) == 0.25f);
    nota_engine_reset(e);
    assert(nota_routing_object_id(e, first, -1, -1, 4, -1) == 0);
    CALL(nota_routing_object_id);
    nota_engine_destroy(e);
    return 0;
}
