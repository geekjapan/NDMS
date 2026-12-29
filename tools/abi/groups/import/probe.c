/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include "../../probe_paths.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)
static void bytes(FILE *file, const void *data, size_t len) { assert(fwrite(data, 1, len, file) == len); }
static void word(FILE *file, unsigned value) {
    unsigned char raw[] = {value, value >> 8}; bytes(file, raw, sizeof(raw));
}
static void dword(FILE *file, unsigned value) { word(file, value); word(file, value >> 16); }
static void zeros(FILE *file, size_t len) { while (len--) assert(fputc(0, file) == 0); }
static long chunk(FILE *file, const char *tag) { bytes(file, tag, 4); long at = ftell(file); dword(file, 0); return at; }
static void finish(FILE *file, long mark) {
    long end = ftell(file);
    unsigned size = (unsigned)(end - mark - 4);
    assert(fseek(file, mark, SEEK_SET) == 0); dword(file, size);
    assert(fseek(file, end, SEEK_SET) == 0); if (size % 2) zeros(file, 1);
}
static void field(FILE *file, const char *name) { size_t len = strlen(name); assert(len <= 20); bytes(file,name,len); zeros(file,20-len); }

static void make_wave(const char *path) {
    FILE *file=probe_fopen(path,"wb"); assert(file);
    long riff=chunk(file,"RIFF"); bytes(file,"WAVE",4);
    long fmt=chunk(file,"fmt "); word(file,1); word(file,2); dword(file,48000); dword(file,192000); word(file,4); word(file,16); finish(file,fmt);
    long data=chunk(file,"data");
    for (int i=0;i<192000;i++) {
        int hit = i % 24000 == 257;
        word(file,hit ? 16384 : 0); word(file,hit ? (uint16_t)-8192 : 0);
    }
    finish(file,data); finish(file,riff); assert(fclose(file)==0);
}

static void make_sf2(const char *path) {
    FILE *file=probe_fopen(path,"wb"); assert(file);
    long riff=chunk(file,"RIFF"); bytes(file,"sfbk",4);
    long info=chunk(file,"LIST"); bytes(file,"INFO",4);
    long vers=chunk(file,"ifil"); word(file,2); word(file,4); finish(file,vers);
    long name=chunk(file,"INAM"); bytes(file,"Synthetic%",11); finish(file,name); finish(file,info);
    long data=chunk(file,"LIST"); bytes(file,"sdta",4);
    long samples=chunk(file,"smpl"); zeros(file,128); finish(file,samples); finish(file,data);
    long hydra=chunk(file,"LIST"); bytes(file,"pdta",4);
    long preset=chunk(file,"phdr");
    field(file,"Pulse"); word(file,4); word(file,2); word(file,0); zeros(file,12);
    field(file,"EOP"); word(file,0); word(file,0); word(file,1); zeros(file,12); finish(file,preset);
    long body=chunk(file,"pbag"); word(file,0); word(file,0); word(file,1); word(file,0); finish(file,body);
    body=chunk(file,"pgen"); word(file,41); word(file,0); word(file,0); word(file,0); finish(file,body);
    body=chunk(file,"inst"); field(file,"Mono"); word(file,0); field(file,"EOI"); word(file,1); finish(file,body);
    body=chunk(file,"ibag"); word(file,0); word(file,0); word(file,2); word(file,0); finish(file,body);
    body=chunk(file,"igen"); word(file,54); word(file,1); word(file,53); word(file,0); word(file,0); word(file,0); finish(file,body);
    body=chunk(file,"shdr"); field(file,"Impulse"); dword(file,0); dword(file,64); dword(file,10); dword(file,50); dword(file,48000);
    assert(fputc(60,file)==60); zeros(file,1); word(file,0); word(file,1);
    field(file,"EOS"); zeros(file,26); finish(file,body);
    finish(file,hydra); finish(file,riff); assert(fclose(file)==0);
}

int main(int argc,char **argv) {
    assert(argc==2);
    char wav[1024],sf2[1024];
    assert(snprintf(wav,sizeof(wav),"%s/試験.wav",argv[1]) < (int)sizeof(wav));
    assert(snprintf(sf2,sizeof(sf2),"%s/試験.sf2",argv[1]) < (int)sizeof(sf2));
    make_wave(wav); make_sf2(sf2);

    assert(!nota_audio_import_open(NULL));
    NotaAudioImport *job=nota_audio_import_open(wav); assert(job); CALL(nota_audio_import_open);
    NotaAudioImportInfo info;
    assert(nota_audio_import_info(job,&info)==NOTA_OK && info.channels==2 && info.sample_rate==48000 && info.total_frames==192000 && info.decoded_frames==0 && !info.done);
    float peaks[4];
    assert(nota_audio_import_peaks(job,peaks,2)==2 && peaks[0]==1.0f && peaks[1]==-1.0f);
    int64_t count=nota_audio_import_peak_table(job,NULL,0);
    assert(count==750);
    float *table=malloc((size_t)count*sizeof(float)); assert(table);
    for (int64_t i=0;i<count;i++) table[i]=i%2 ? 0.4f : -0.4f;
    assert(!nota_audio_import_seed_peak_table(job,table,count-1));
    assert(nota_audio_import_seed_peak_table(job,table,count));
    assert(nota_audio_import_peaks(job,peaks,2)==2 && peaks[0]==-0.4f && peaks[1]==0.4f);
    CALL(nota_audio_import_seed_peak_table);
    NotaSampleAnalysis analysis;
    assert(nota_audio_import_analyze(job,&analysis)==NOTA_ERR_INVALID_ARG);
    assert(nota_audio_import_detect_tempo(job)==0.0);
    assert(nota_audio_import_step(job,1024)==1);
    assert(nota_audio_import_info(job,&info)==NOTA_OK && info.decoded_frames==1024 && !info.done);
    assert(nota_audio_import_step(job,192000)==0 && nota_audio_import_step(job,10)==0); CALL(nota_audio_import_step);
    assert(nota_audio_import_info(job,&info)==NOTA_OK && info.decoded_frames==192000 && info.done); CALL(nota_audio_import_info);
    assert(nota_audio_import_peaks(job,peaks,2)==2 && peaks[0]==0.0f && peaks[1]==0.125f); CALL(nota_audio_import_peaks);
    assert(nota_audio_import_peak_table(job,table,count)==count && table[0]==0.0f && table[1]==0.125f); CALL(nota_audio_import_peak_table);
    assert(fabs(nota_audio_import_detect_tempo(job)-120.0) <=0.5); CALL(nota_audio_import_detect_tempo);
    assert(nota_audio_import_analyze(job,&analysis)==NOTA_OK && analysis.channels==2 && analysis.duration_sec==4.0);
    assert(fabs(analysis.bpm-120.0)<=0.5 && fabs(analysis.peak_db+18.0618)<0.002 && analysis.key_tonic==-1);
    for (int i=0;i<NOTA_TIMBRE_DIMS;i++) assert(isfinite(analysis.timbre[i]));
    CALL(nota_audio_import_analyze);
    assert(nota_sample_analyze_file(wav,0.01,&analysis)==NOTA_OK && analysis.duration_sec==4.0 && analysis.bpm==0.0 && analysis.channels==2); CALL(nota_sample_analyze_file);
    double rate=0;
    assert(nota_file_decode_mono(wav,0.01,NULL,0,&rate)==480 && rate==48000);
    float mono[258]; assert(nota_file_decode_mono(wav,0.01,mono,258,NULL)==258 && mono[257]==0.125f); CALL(nota_file_decode_mono);
    nota_audio_import_close(job); assert(nota_audio_import_step(job,1)==-1); CALL(nota_audio_import_close);
    free(table);

    char text[4096],tiny[5];
    int size=nota_sf2_inspect(sf2,NULL,0);
    assert(size>4 && nota_sf2_inspect(sf2,tiny,sizeof(tiny))==size && tiny[4]=='\0' && memcmp(tiny,"stat",4)==0);
    assert(nota_sf2_inspect(sf2,text,sizeof(text))==size && strcmp(text,"status 0\tSynthetic%25\npreset 2\t4\t0\tPulse\n")==0); CALL(nota_sf2_inspect);
    FILE *font=probe_fopen(sf2,"rb"); assert(font);
    unsigned char font_bytes[2048]; size_t n=fread(font_bytes,1,sizeof(font_bytes),font); assert(n>0 && n<sizeof(font_bytes)); assert(fclose(font)==0);
    assert(nota_sf2_inspect_bytes(font_bytes,(int)n,text,sizeof(text))==size && strstr(text,"preset 2\t4\t0\tPulse"));
    assert(nota_sf2_inspect_bytes(font_bytes,12,text,sizeof(text))>0 && strcmp(text,"status 2\t\n")==0); CALL(nota_sf2_inspect_bytes);
    assert(nota_sf2_import_preset(sf2,2,4,-1,text,sizeof(text))>0 && strstr(text,"meta 2\t4\t0\t1\t0\n") && strstr(text,"group Mono\nfile 0\t0\t0\n"));
    assert(strstr(text,"zone 0\t0\t60\t0\t127\t0\t127\t0\t-0\t0\t0\t-1\t1\t10\t50\t0\t0\n"));
    assert(nota_sf2_import_preset(sf2,99,4,-1,text,sizeof(text))>0 && strcmp(text,"error nopreset\tno preset 099:004\n")==0); CALL(nota_sf2_import_preset);

    NotaEngine *engine=nota_engine_create(); assert(engine);
    int track=nota_engine_add_audio_track(engine); assert(track>0);
    assert(nota_track_add_audio_clip(engine,track,wav,0.0)==0);
    assert(nota_clip_auto_warp_bpm(engine,track,1,60.0)==0.0);
    assert(nota_clip_auto_warp_bpm(engine,track,0,60.0)==60.0);
    assert(nota_session_add_audio_clip(engine,track,3,wav,8.0,4800.0,48000,1.0f));
    assert(nota_clip_auto_warp_bpm(engine,track,-2,120.0)==0.0);
    assert(nota_clip_auto_warp_bpm(engine,track,-5,120.0)==120.0);
    assert(nota_session_slot_length(engine,track,3)==2.0);
    assert(nota_clip_auto_warp_bpm(engine,track,-5,NAN)==0.0);
    assert(nota_session_slot_length(engine,track,3)==2.0);
    double source[2],beats[2];
    assert(nota_clip_get_warp_markers(engine,track,-5,source,beats,2)==2);
    assert(source[0]==4800.0 && source[1]==52800.0 && beats[0]==0.0 && beats[1]==2.0);
    assert(nota_clip_set_warp_trim(engine,track,-5,0.25,1.75)==NOTA_OK);
    assert(nota_session_slot_length(engine,track,3)==1.5);
    assert(nota_clip_set_warp_length(engine,track,-5,1.25)==NOTA_OK);
    assert(nota_session_slot_length(engine,track,3)==1.0);
    assert(nota_clip_set_warp(engine,track,-5,0,-1)==NOTA_OK);
    assert(nota_session_slot_length(engine,track,3)==2.0);
    assert(nota_clip_set_warp(engine,track,-5,1,-1)==NOTA_OK);
    assert(nota_session_slot_length(engine,track,3)==1.0);
    assert(nota_clip_auto_warp_bpm(engine,track,-5,180.0)==180.0);
    assert(nota_session_slot_length(engine,track,3)==3.0);
    assert(nota_clip_set_warp(engine,track,-5,0,-1)==NOTA_OK);
    assert(nota_clip_set_source_region(engine,track,-5,0.0,192000)==NOTA_OK);
    assert(nota_session_slot_length(engine,track,3)==8.0);
    assert(fabs(nota_clip_auto_warp_bpm(engine,track,-5,0.0)-120.0)<=0.5);
    assert(nota_session_slot_length(engine,track,3)==8.0);
    assert(nota_clip_get_warp_markers(engine,track,0,source,beats,2)==2);
    assert(source[0]==0.0 && source[1]==192000.0 && beats[0]==0.0 && beats[1]==4.0);
    assert(nota_engine_set_offline_render(engine,1,48000.0)==NOTA_OK);
    assert(nota_transport_play(engine)==NOTA_OK);
    float *pcm=calloc(144000 * 2,sizeof(float)); assert(pcm);
    assert(nota_engine_render_offline_at(engine,pcm,144000,48000.0)==NOTA_OK);
    float max=0.0f;
    for (int i=0;i<96000*2;i++) max=fmaxf(max,fabsf(pcm[i]));
    assert(max>0.001f);
    for (int i=97000*2;i<144000*2;i++) assert(pcm[i]==0.0f);
    free(pcm); nota_engine_destroy(engine); CALL(nota_clip_auto_warp_bpm);

    printf("layout NotaAudioImportInfo %zu %zu channels=%zu sample_rate=%zu total_frames=%zu decoded_frames=%zu done=%zu\n",
        sizeof(NotaAudioImportInfo), _Alignof(NotaAudioImportInfo), offsetof(NotaAudioImportInfo,channels), offsetof(NotaAudioImportInfo,sample_rate), offsetof(NotaAudioImportInfo,total_frames), offsetof(NotaAudioImportInfo,decoded_frames), offsetof(NotaAudioImportInfo,done));
    printf("layout NotaSampleAnalysis %zu %zu duration_sec=%zu sample_rate=%zu bpm=%zu channels=%zu key_tonic=%zu key_mode=%zu key_confidence=%zu tail_ratio=%zu peak_db=%zu rms_db=%zu timbre=%zu\n",
        sizeof(NotaSampleAnalysis), _Alignof(NotaSampleAnalysis), offsetof(NotaSampleAnalysis,duration_sec), offsetof(NotaSampleAnalysis,sample_rate), offsetof(NotaSampleAnalysis,bpm), offsetof(NotaSampleAnalysis,channels), offsetof(NotaSampleAnalysis,key_tonic), offsetof(NotaSampleAnalysis,key_mode), offsetof(NotaSampleAnalysis,key_confidence), offsetof(NotaSampleAnalysis,tail_ratio), offsetof(NotaSampleAnalysis,peak_db), offsetof(NotaSampleAnalysis,rms_db), offsetof(NotaSampleAnalysis,timbre));
    return 0;
}
