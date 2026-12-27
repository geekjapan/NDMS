// SPDX-License-Identifier: AGPL-3.0-only

#include <ndms/rack_instrument.h>
#include <ndms/track_plugin.h>
#include <ndms/stock_au.h>
#include <stddef.h>

_Static_assert(sizeof(NdmsRackInstrumentSelection) == 40, "selection size");
_Static_assert(_Alignof(NdmsRackInstrumentSelection) == 8, "selection alignment");
_Static_assert(offsetof(NdmsRackInstrumentSelection, token) == 0, "token offset");
_Static_assert(offsetof(NdmsRackInstrumentSelection, digest) == 8, "digest offset");

#include <assert.h>
#include <stdio.h>
#include <string.h>

static const char instrument_id[] = "vst3:4e444d53544553544e4f544556335431";
static const char effect_id[] = "vst3:4e444d53544553544741494e56335431";
static const char stock_id[] = "au:aufx:lpas:appl";

static void xml_path(FILE *file, const char *path) {
    for (; *path; path++) {
        switch (*path) {
        case '&': assert(fputs("&amp;", file) >= 0); break;
        case '<': assert(fputs("&lt;", file) >= 0); break;
        case '"': assert(fputs("&quot;", file) >= 0); break;
        default: assert(fputc((unsigned char)*path, file) != EOF); break;
        }
    }
}

static void catalog(const char *path, const char *effect) {
    FILE *file = fopen("plugins.xml", "wx");
    assert(file);
    assert(fputs("<KNOWNPLUGINS><PLUGIN name=\"AULowpass\" format=\"AudioUnit\" "
        "manufacturer=\"Apple\" notaId=\"au:aufx:lpas:appl\"/>"
        "<PLUGIN name=\"NDMS Note Fixture\" isInstrument=\"1\" format=\"VST3\" "
        "manufacturer=\"NDMS\" notaId=\"vst3:4e444d53544553544e4f544556335431\" file=\"", file) >= 0);
    xml_path(file, path);
    assert(fputs("\"/><PLUGIN name=\"NDMS Gain Fixture\" format=\"VST3\" "
        "manufacturer=\"NDMS\" notaId=\"vst3:4e444d53544553544741494e56335431\" file=\"", file) >= 0);
    xml_path(file, effect);
    assert(fputs("\"/></KNOWNPLUGINS>", file) >= 0 && fclose(file) == 0);
}

static void stock_authorization(const char *worker) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int index = nota_pluginhost_index_of_id(stock_id);
    int track = nota_engine_add_audio_track(engine);
    assert(index >= 0 && track > 0);
    assert(nota_track_add_effect_plugin(engine, track, index) < 0);
    assert(ndms_pluginhost_allow_stock_au(NULL, worker) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_allow_stock_au(engine, "relative-worker") == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_allow_stock_au");
    assert(ndms_pluginhost_allow_stock_au(engine, worker) == NOTA_OK);
    const int slot = nota_track_add_effect_plugin(engine, track, index);
    assert(slot == 0 && nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(nota_device_plugin_load_state(engine, track, slot) == 0);
    assert(nota_plugin_param_count(engine, track, slot) == 2);
    nota_engine_reset(engine);
    track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_effect_plugin(engine, track, index) < 0);
    nota_engine_destroy(engine);
    puts("allow ndms_pluginhost_allow_stock_au");
}

static void rack_authorization(const char *worker, const char *fixture) {
    NotaEngine *engine = nota_engine_create();
    NotaEngine *other = nota_engine_create();
    assert(engine && other);
    const int index = nota_pluginhost_index_of_id(instrument_id);
    const int track = nota_engine_add_instrument_rack_track(engine);
    assert(index >= 0 && track > 0);
    assert(nota_rack_add_plugin_instrument_chain(engine, track, index) == -1);

    struct {
        uint64_t before;
        NdmsRackInstrumentSelection selection;
        uint64_t after;
    } record = {.before = 61, .after = 73};
    assert(ndms_pluginhost_stage_rack_instrument(
        engine, worker, "relative.vst3", instrument_id, &record.selection) == NOTA_ERR_INVALID_ARG);
    assert(record.selection.token == 0);
    puts("deny ndms_pluginhost_stage_rack_instrument");
    assert(ndms_pluginhost_stage_rack_instrument(
        engine, worker, fixture, instrument_id, &record.selection) == NOTA_OK);
    assert(record.before == 61 && record.after == 73 && record.selection.token > 0);
    uint8_t zero_digest[32] = {0};
    assert(memcmp(record.selection.digest, zero_digest, sizeof(zero_digest)) != 0);
    assert(nota_rack_add_plugin_instrument_chain(engine, track, index) == -1);
    puts("allow ndms_pluginhost_stage_rack_instrument");

    assert(ndms_pluginhost_cancel_rack_instrument_selection(NULL) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_cancel_rack_instrument_selection");
    assert(ndms_pluginhost_cancel_rack_instrument_selection(engine) == NOTA_OK);
    assert(ndms_pluginhost_approve_rack_instrument(engine, instrument_id, &record.selection) == NOTA_ERR_INVALID_ARG);
    puts("allow ndms_pluginhost_cancel_rack_instrument_selection");

    NdmsRackInstrumentSelection selection;
    assert(ndms_pluginhost_stage_rack_instrument(
        engine, worker, fixture, instrument_id, &selection) == NOTA_OK);
    assert(selection.token != record.selection.token);
    assert(memcmp(selection.digest, record.selection.digest, sizeof(selection.digest)) == 0);
    NdmsRackInstrumentSelection altered = selection;
    altered.digest[sizeof(altered.digest) - 1] ^= 1;
    assert(ndms_pluginhost_approve_rack_instrument(engine, instrument_id, &altered) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_approve_rack_instrument(other, instrument_id, &selection) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_approve_rack_instrument(
        engine, "vst3:00000000000000000000000000000000", &selection) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_approve_rack_instrument");
    assert(ndms_pluginhost_approve_rack_instrument(engine, instrument_id, &selection) == NOTA_OK);
    assert(ndms_pluginhost_approve_rack_instrument(engine, instrument_id, &selection) == NOTA_ERR_INVALID_ARG);
    assert(nota_rack_add_plugin_instrument_chain(engine, track, index) == 0);
    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(strcmp(nota_rack_chain_instrument_plugin_id(engine, track, 0), instrument_id) == 0);
    assert(nota_rack_chain_instrument_param_count(engine, track, 0) > 0);
    puts("allow ndms_pluginhost_approve_rack_instrument");

    assert(ndms_pluginhost_revoke_rack_instrument(NULL) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_revoke_rack_instrument");
    assert(ndms_pluginhost_revoke_rack_instrument(engine) == NOTA_OK);
    assert(nota_rack_add_plugin_instrument_chain(engine, track, index) == -1);
    nota_engine_destroy(other);
    nota_engine_destroy(engine);
    puts("allow ndms_pluginhost_revoke_rack_instrument");
}

static void track_authorization(const char *worker, const char *fixture) {
    NotaEngine *engine = nota_engine_create();
    NotaEngine *other = nota_engine_create();
    assert(engine && other);
    const int index = nota_pluginhost_index_of_id(effect_id);
    const int track = nota_engine_add_audio_track(engine);
    assert(index >= 0 && track > 0);
    assert(nota_track_add_effect_plugin(engine, track, index) < 0);

    NdmsTrackEffectSelection receipt;
    assert(ndms_pluginhost_stage_track_effect(NULL, worker, fixture, effect_id,
        &receipt) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_stage_track_effect");
    assert(ndms_pluginhost_stage_track_effect(engine, worker, fixture, effect_id,
        &receipt) == NOTA_OK);
    assert(receipt.token != 0);
    assert(nota_track_add_effect_plugin(engine, track, index) < 0);
    puts("allow ndms_pluginhost_stage_track_effect");

    NdmsTrackEffectSelection altered = receipt;
    altered.digest[0] ^= 1;
    assert(ndms_pluginhost_approve_track_effect(engine, effect_id, &altered) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_approve_track_effect(other, effect_id, &receipt) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_approve_track_effect");
    assert(ndms_pluginhost_approve_track_effect(engine, effect_id, &receipt) == NOTA_OK);
    assert(ndms_pluginhost_approve_track_effect(engine, effect_id, &receipt) == NOTA_ERR_INVALID_ARG);
    const int slot = nota_track_add_effect_plugin(engine, track, index);
    assert(slot == 0 && nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(nota_plugin_param_count(engine, track, slot) == 1);
    assert(nota_plugin_param_set(engine, track, slot, 0, 0.25) == NOTA_OK);
    puts("allow ndms_pluginhost_approve_track_effect");

    assert(ndms_pluginhost_revoke_track_effect(NULL) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_revoke_track_effect");
    assert(ndms_pluginhost_revoke_track_effect(engine) == NOTA_OK);
    assert(nota_plugin_param_count(engine, track, slot) == 0);
    puts("allow ndms_pluginhost_revoke_track_effect");

    assert(ndms_pluginhost_attach_track_effect(engine, track, slot) == NOTA_ERR_INVALID_ARG);
    puts("deny ndms_pluginhost_attach_track_effect");
    assert(ndms_pluginhost_stage_track_effect(engine, worker, fixture, effect_id,
        &receipt) == NOTA_OK);
    assert(ndms_pluginhost_approve_track_effect(engine, effect_id, &receipt) == NOTA_OK);
    assert(nota_plugin_param_count(engine, track, slot) == 0);
    assert(ndms_pluginhost_attach_track_effect(engine, track, slot) == NOTA_OK);
    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(nota_plugin_param_get(engine, track, slot, 0) == 0.25);
    puts("allow ndms_pluginhost_attach_track_effect");
    nota_engine_destroy(other);
    nota_engine_destroy(engine);
}

int main(int argc, char **argv) {
    assert(argc == 5);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    catalog(argv[3], argv[4]);
    stock_authorization(argv[2]);
    rack_authorization(argv[2], argv[3]);
    track_authorization(argv[2], argv[4]);
    printf("layout %zu %zu %zu %zu\n", sizeof(NdmsRackInstrumentSelection),
        _Alignof(NdmsRackInstrumentSelection), offsetof(NdmsRackInstrumentSelection, token),
        offsetof(NdmsRackInstrumentSelection, digest));
}
