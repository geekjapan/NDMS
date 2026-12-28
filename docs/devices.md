# デバイスの操作

トラック上のデバイス名を選択して操作する。現在の音声処理から読み取る波形や再生位置を確認するには、出力先を接続して再生を始める。

## Strata でループを録る

1. 録りたい信号の後段に Strata を挿入し、バイパスを解除して曲を再生する。
2. 「Record」で録音を開始する。「Play」で最初のループを閉じる。「Overdub」で次の音を重ねられる。レイヤーは最大 8 枚。
3. 録音したレイヤーを選び、音量と「Mute」でバランスを調整する。最後のレイヤーを外すには「Undo layer」、すべて消すには「Clear」を使う。
4. 曲を保存すると、ループもプロジェクトに残る。外部のファイルにするには「Export loop as WAV」でミックスを、「Export layer 1 as WAV」などで各レイヤーを新しいステレオ WAV に書き出す。既存のファイルには上書きしない。

曲全体を停止しても、その時点までに録音した音は残る。音声処理が録音を開始する前に停止した場合は、新しいレイヤーを作らない。録音中と保存用に音声をコピーしている間はプロジェクトの編集を待つ。取り込みが終わると 1 テイクごとに取り消せる。

## 素材を編集する

| デバイス | 操作 |
|---|---|
| Sampler | 波形上で範囲とループの端をドラッグし、スライスの境界と「First MIDI note」を設定する。「Create MIDI clip」で各区間に対応するノートを同じトラックに並べる。 |
| Grain | サンプルを読み込み、再生中の粒の分布を波形上で確認する。 |
| Aurora | 各オシレーターの「Import…」から音声を選び、波形テーブルを差し替える。 |
| Chamber | 「Load IR…」からインパルス応答を読み込み、残響と EQ を調整する。 |
| Lens | 捕捉した波形を「Export WAV」で新しいモノラル WAV に書き出す。 |

## ラックを調整する

- 楽器ラックの「Zones」で「Key」と「Velocity」の両端をドラッグする。鍵盤にポインターを置くと、ベロシティ 100 で反応するチェーンを確認できる。
- ラックを「Select」モードにすると、「Select」の範囲にセレクターが入ったチェーンが鳴る。「Macros」では複数の操作先を一つのつまみに割り当てられる。上限と下限を入れ替えると、その操作先だけ逆向きに動く。
- Drum Rack と Rhythm の「Factory kit」から 25 種のキットを選べる。ブラウザーでも各機器の下にキットが並ぶ。選択中の Drum Rack または Rhythm のキットを入れ替えるには、キット名をクリックする。別のトラックを作るには Alt（Mac では Option）を押しながらクリックする。
- ブラウザーから Arrangement や Session の Drum Rack または Rhythm にキットをドラッグしても入れ替えられる。空白にドロップすると新しいトラックができる。どちらも 1 回の取り消しで元に戻せる。
- Drum Rack の「Pads」でバンクを選び、パッドを押して試聴する。右クリックで名前やチョークグループを変えられる。「Mixer」で音量とパン、「Chain」で選んだパッドの機器を調整する。

## MIDI エフェクトを設定する

Arpeggiator、Scale、Note Length、Velocity、Random、Chord のカードには、各機器の設定と処理結果を確認できるグラフがある。たとえば Scale では「Root」と「Scale」を選び、「Note map」で入力音がどの音に移るかを確認する。設定を戻すときは曲の取り消し操作を使う。

## 確認できる範囲

次のテストは合成音とソフトウェアの再生クロックを使う。録音、重ね録り、停止、保存と再読込、出力切り替え、対象デバイスの差し替え、既存ファイルの保護を確認する。

```sh
cargo test --locked -p ndms-desktop --bin ndms-desktop -- card_actions::tests:: stopping_before_strata_record --test-threads=1
cargo test --locked -p ndms-desktop --bin ndms-desktop -- devices_editor::racks:: devices_editor::midi_panel:: devices_editor::card_tests:: --test-threads=1
```

実機のオーディオ入力と、OS のファイル選択画面はこの試験の対象外。[エフェクトの音声比較](verification/effects.md) は各カードの操作試験とは別に記録している。
