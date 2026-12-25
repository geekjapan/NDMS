// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var tracks = engine.Tracks;
var first = tracks.AddAudio();
var second = tracks.AddAudio();
var group = tracks.AddGroup();
Require(group.Id > second.Id);
Call("nota_engine_add_group_track");
Require(tracks.TrySetGroup(first, group) && Parent(first) == group.Id);
Require(!tracks.TrySetGroup(group, first));
Call("nota_engine_set_track_group");
var identity = first.GetRoutingObjectId(-1, -1, 4, -1);
Require(identity != 0);
Require(tracks.TryMove(group, 0) && Parent(first) == group.Id);
Require(first.GetRoutingObjectId(-1, -1, 4, -1) == identity);
Call("nota_engine_move_track");

CheckRoutingIdentity();

first.ColorIndex = 3;
Require(first.ColorIndex == 3);
Call("nota_track_set_color");
Call("nota_track_get_color");
first.IsPianoFolded = true;
Require(first.IsPianoFolded);
Call("nota_track_set_piano_fold");
Call("nota_track_get_piano_fold");
Require(group.SetEditLink(true) && group.IsEditLinked && !first.SetEditLink(true));
Call("nota_track_set_edit_link");
Call("nota_track_get_edit_link");
first.SetCue(true);
Require(first.IsCued);
first.SetCue(false);
Require(!first.IsCued);
Call("nota_track_set_cue");
Call("nota_track_get_cue");

var bus = tracks.AddReturn() ?? throw new InvalidOperationException();
Require(tracks.ReturnCount == 1 && tracks.GetReturnIndex(bus.Id) == 0);
Call("nota_engine_add_return_track");
Call("nota_engine_return_track_count");
Call("nota_track_return_index");
first.SetSend(0, -0.25f);
Require(first.GetSend(0) == -0.25f);
Call("nota_track_set_send");
Call("nota_track_get_send");
Require(first.SetSendConnections([bus.Id], [0.5f]) && first.GetSend(0) == 0.5f);
Require(!first.SetSendConnections([bus.Id, bus.Id], [0f, 0.5f]) && first.GetSend(0) == 0.5f);
Call("nota_track_set_send_connections");

var compressor = first.Devices.AddAudioEffectIndex(1);
Require(compressor == 0 && first.GetRoutingSidechainKind(-1, -1, 1, compressor) == 1);
Call("nota_routing_sidechain_kind");
var key = new SidechainSettings(second.Id, -1, true, 6f, 0.5f);
Require(first.SetRoutingSidechain(-1, -1, 1, compressor, key) == 0);
Call("nota_routing_set_sidechain");
Require(first.TryGetRoutingSidechain(-1, -1, 1, compressor, out var applied) && applied == key);
Call("nota_routing_sidechain");

var duplicate = tracks.Duplicate(first) ?? throw new InvalidOperationException();
Require(Parent(duplicate) == group.Id && duplicate.ColorIndex == 3);
Call("nota_engine_duplicate_track");
var blank = tracks.AddLike(first) ?? throw new InvalidOperationException();
Require(Parent(blank) == -1 && blank.ColorIndex == -1);
Call("nota_engine_add_track_like");
var selected = tracks.Duplicate([group.Id]);
Require(selected.Count == 3 && Parent(selected[1]) == selected[0].Id && Parent(selected[2]) == selected[0].Id);
Call("nota_engine_duplicate_tracks");
Require(tracks.Remove([selected[0].Id]) && !selected[0].IsAvailable && !selected[1].IsAvailable);
Call("nota_engine_remove_tracks");
Require(!tracks.HasClipboard && tracks.Copy(first) && tracks.HasClipboard);
Call("nota_track_copy");
Call("nota_track_has_clipboard");
first.ColorIndex = 7;
var pasted = tracks.Paste() ?? throw new InvalidOperationException();
Require(pasted.ColorIndex == 3 && Parent(pasted) == -1);
Call("nota_track_paste");
Require(tracks.Copy([group.Id]));
Call("nota_track_copy_many");
var pastedGroup = tracks.PasteAfter(-1);
Require(pastedGroup.Length == 3);
Call("nota_track_paste_after");
var grouped = tracks.Group([second.Id, blank.Id]) ?? throw new InvalidOperationException();
Require(Parent(second) == grouped.Id && Parent(blank) == grouped.Id);
Call("nota_engine_create_group");
Require(tracks.TryUngroup(grouped) && !grouped.IsAvailable && Parent(second) == -1);
Call("nota_engine_ungroup");

static int Parent(Track track) => track.TryGetSnapshot(out var snapshot) ? snapshot.GroupId : int.MinValue;
static void Call(string symbol) => Console.WriteLine("call " + symbol);
static void CheckRoutingIdentity()
{
    using var engine = new Engine();
    var tracks = engine.Tracks;
    var first = tracks.AddAudio();
    var rackSlot = first.Devices.AddAudioEffectIndex(5);
    Require(rackSlot >= 0);
    var router = first.Devices.EffectRackAt(rackSlot);
    var chain = 0;
    var chainIdentity = router.GetChainId(chain);
    Require(chainIdentity > 0);
    Require(router.AddAudioEffect(chain, 0) == 0 && router.AddAudioEffect(chain, 0) == 1);
    var left = router.GetChainDeviceTarget(chain, 0) ?? throw new InvalidOperationException("Left EQ identity");
    var right = router.GetChainDeviceTarget(chain, 1) ?? throw new InvalidOperationException("Right EQ identity");
    Require(left.Identity != 0 && right.Identity != 0 && left.Identity != right.Identity);
    Require(router.MoveChainDevice(chain, 0, 1));
    Require(!left.IsAvailable && !right.IsAvailable);
    Require(router.GetChainDeviceTarget(chain, 1)?.Identity == left.Identity);
    Require(router.GetChainDeviceTarget(chain, 0)?.Identity == right.Identity);
    Require(engine.History.Undo());
    Require(left.IsAvailable && right.IsAvailable && router.GetChainId(chain) == chainIdentity);
    var rackEffect = first.Devices.AudioEffectAt(rackSlot) ?? throw new InvalidOperationException("Top rack identity");
    Require((ulong)rackEffect.Id == first.GetRoutingObjectId(-1, -1, 1, rackSlot));
    var synthTrack = tracks.AddInstrument(InstrumentKind.Synth);
    Require(synthTrack.Devices.InstrumentId > 0 &&
        (ulong)synthTrack.Devices.InstrumentId == synthTrack.GetRoutingObjectId(-1, -1, 0, -1));
    Call("nota_track_device_id");
    Call("nota_track_instrument_id");
    Call("nota_rackdev_chain_id");
    Call("nota_routing_object_id");
}

static void Require(bool condition)
{
    if (!condition) throw new InvalidOperationException("Track binding assertion failed.");
}
