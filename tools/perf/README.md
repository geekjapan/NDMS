# 性能を確かめる

普段の検査は次の 3 つ。どれも合成した曲だけを使う。macOS で元版と直接比べる計測は[後半](#p04-のオフライン出力を計測する)にある。

| コマンド | 調べるもの |
| --- | --- |
| `python3 tools/perf/smoke.py` | CLI をビルドし、保存、履歴、3 種のブロック長の出力を確かめる。PCM は `tests/reference` と照合し、差の上限は 0.000001 |
| `python3 tools/perf/gate.py --base <リビジョン>` | 作業ツリーのエンジンを基点と比べる。シナリオごとに、命令数が 1% を超えて増えるか、時間が 15% を超えて延びると失敗 |
| `python3 tools/perf/idle.py target/release/ndms-desktop` | 32 トラックの曲を開いて止めたまま、デスクトップの CPU 使用量を測る。1 コアの 5% を超えると失敗 |

`gate.py` と `idle.py` の終了コードは、0 が合格、1 が失敗、2 が未測定（`not_run`）。**測れなかった検査は合格にしない。** 命令数だけが取れないときも、時間が合格なら全体は `not_run` になる。

## 性能ゲート

シナリオは内蔵エフェクト全種、内蔵音源全種、`effect-base`、`mix-1`、`mix-32`、`silent-32`。`gate/scenarios.rs` の同じソースを、基点と作業ツリーのそれぞれのエンジンと `Cargo.lock` でビルドする。基点は `git archive` で一時フォルダーに書き出す。`--only` に名前の一部を渡すと対象を絞れる。

- 命令数は Valgrind の Callgrind で、`Renderer::process` の区間だけを数える。Valgrind がない Linux では、同じ区間を ptrace で 1 命令ずつ進めて数える。この方法は遅いので 2 ブロックに短縮する。同じプログラムなら、どちらも負荷に関係なく同じ値になる。Linux 以外で Valgrind がなければ `not_run` になる。
- 時間は音声 1 秒分の処理時間。両版を交互に測り、最速の値を比べる。15% を超えたシナリオは回数を増やして測り直す。
- 基点にないシナリオは注記に出す。基点にあったシナリオが消えたときは `not_run` にする。

`--report <既存のフォルダー>` で `report.json` と `report.md` を書く。

## 待機時の CPU

Linux では専用の Xvfb を立て、デスクトップには Unix ソケット以外を開かせない。`Xvfb`、`openbox`、`xauth`、`xdotool`、`xprop` が必要。macOS と Windows ではログイン中の画面で起動するので、初回起動の「What's New」は開いたままになる。音声機器のない環境では、画面側の負荷だけを測る。エンジン側の待機は `silent-32` で見る。

## CI

[ci.yml](ci.yml) は、プルリクエストごとに 3 つの OS でスモーク検査と待機時の CPU を、Linux で性能ゲートを実行する設定。このリポジトリではまだ有効にしていない。使うときは `.github/workflows/engine.yml` にコピーする。

検査自体の試験は `cd tools/perf && python3 -m unittest test_gate test_idle` で実行する。

## P04 のオフライン出力を計測する

macOS arm64 上で、元版 Nota と NDMS の Release ビルドを同じ合成バンドルで計測する。Python 3、.NET 10 SDK、Rust が必要。元版は [基準出力の再生成](../reference/README.md) で作った `capture.json` と、そこに記録されたビルドを使う。

ビルドを先に済ませる。NDMS CLI とミックス計測プログラムには同じチェックアウトを使う。`prepare` は空の作業ディレクトリ内で、元版 .NET の呼び出しプログラムと NDMS のミックス計測プログラムをオフラインでビルドする。Cargo の依存パッケージはローカルのキャッシュを使う。

```bash
cargo build --locked --release -p ndms-cli
work=$(mktemp -d)
python3 tools/perf/bench.py prepare "$capture_dir/capture.json" "$work"
```

他のビルドが終わってから計測する。

```bash
python3 tools/perf/bench.py run "$work" target/release/ndms
```

- 全体時間はプロセス起動から終了まで。元版の `ProjectStore` と NDMS の `ndms render` が、それぞれバンドルを開いて PCM ファイルを書き出す。.NET と Rust の起動時間やファイル書き出しの実装差も含む。
- ミックス時間は、バンドルを読み込み、同じ長さを一度処理して先頭に戻した後の 64 回のレンダー呼び出し。バッファの確保、音源の読み込み、PCM ファイルの書き出しは計測の外。元版は .NET からネイティブ ABI を呼び、Rust は `Renderer::process` を直接呼ぶ。

両方とも 48 kHz、ステレオ、128 フレームずつ計 8,192 フレームを処理する。初回値を分けて記録し、その後は毎回順序を入れ替えながら 20 組を計測する。OS のファイルキャッシュは消去しない。各プロセスの PCM を基準と照合し、ピーク位置の差、非有限値、全サンプルの最大絶対差が `1e-6` を超える場合は失敗にする。

`run-*` に PCM、各プロセスのログ、中央値と範囲を含む `report.json` を出す。`--pairs 1` で一連の動作を確認できる。
