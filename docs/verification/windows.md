# Windows x64・arm64 のクロスビルドと実行

[04ce385](https://github.com/geekjapan/NDMS/commit/04ce3853c2199aa6b78daf704ac8e1b4cd4b62e6) の Windows x64 と arm64 を Wine の隔離環境で実行した。下記の追加試験と、初回の x64 バイナリの記録を分けて示す。

## Wine 9 での保存と編集

[094426d](https://github.com/geekjapan/NDMS/commit/094426dd33d66b9f17f4b7746f46a91cae03d076) の x64 GNU 版を Wine で再試験し、基本試験 16 グループが通過した。自作 VST2 と VST3 の編集窓と保存後の再読込も仮想ディスプレイで確認した。Windows 実機のドライバーとインストーラーは未検証。

[cf3e8d9](https://github.com/geekjapan/NDMS/commit/cf3e8d973926562da2cf5cf12ad58243b59f7f8f) の x64 GNU 版で PCM、プラグイン、画面など 15 グループが通過した。UTF-8 ロケールの隔離環境で固定入力を準備し、別名保存、分岐した履歴、旧版の取得、保存先の競合を CLI でも検査した。Windows の実機での結果は未取得。

ノート編集の `p05`、`note_geometry`、`note_journal`、`note_starts` の計 37 件と、別枠の `p05_commit_and_undo_one_thousand_note_moves` が通過した。後者はウォーム測定 20 回の絶対上限を検査した。Wine の所要時間を実機の性能値には使わない。

## VST と ABI の再検証

| Rust 1.95.0 のターゲット | 実行環境 | 通過した項目 |
|---|---|---:|
| `x86_64-pc-windows-gnu` | Ubuntu、Wine 9、Xvfb | 14 / 14 |
| `aarch64-pc-windows-gnullvm` | Debian、Wine 12.0~rc3、Xvfb | 16 / 16 |

どちらの DLL も、固定版の `nota_` 関数 1,264 件と NDMS 拡張 11 件を公開していた。[静的検査](../../tools/abi/portable_contract.py)では C のレイアウト 56 件と元版のマネージド側のインポートも照合した。以前の x64 版では固定版の関数が 30 件不足していた。

試験には基準 PCM、WAV の往復、合成 VST の認可、配置、状態保存、再読込を含めた。自作 VST2 と VST3 のエディターでは入力、ゲイン変更、リサイズ、再表示を確認し、閉じたウィンドウのハンドルが無効になることも確認した。ウィンドウマネージャーなしでは Wine の表示がタイムアウトしたため、Xvfb 内で `evilwm -fn fixed` と `xfonts-base` を使った。

arm64 は LLVM-MinGW でリンクした。VST3 バンドルの探索先を `Contents/arm64-win` とし、[Windows arm64 用の差分](../../crates/vendor/plughost-formats-winarm/)を使った。ワーカー単体では `libunwind.dll` が見つからず起動しなかった。検証時は配布ツールチェーンの `libunwind.dll`、`libc++.dll`、`libwinpthread-1.dll` を実行ファイルの隣に置いた。Wine 8 での DLL 不足、Wine 9 と 10 での初期化タイムアウトを経て、独立した Wine 12 環境で再検証した。

Windows 実機での WASAPI、ASIO、WinMM、実製品のエディター、MSVC での製品ビルド、インストーラー、署名、更新、切り戻しは別途確認する。

## Windows x64 GNU 版の追加試験

以下は Wine 9 と仮想入出力による確認。Windows 実機での動作は未確認。

- [ffd89aa](https://github.com/geekjapan/NDMS/commit/ffd89aa10ff388c76e68f9fcfefa4ac141d34d0a) では、自作 ASIO ドライバーで入力の選択、カウントイン、録音位置、リセット前に受け取った音声の保持、再設定など 11 件が通過した。権限を絞ったスクリプトの隔離環境は Wine で作成できず、実行を拒否した。ネイティブ Windows での隔離と権限の検証が残る。
- [5352d7b](https://github.com/geekjapan/NDMS/commit/5352d7b396c9a421802b267e0d9f711c1a4a4870) の WASAPI 試験では仮想機器が排他モードを拒否した（`0x8889000E`）。理由の表示、存在しない機器からの退避と共有モードへの復帰を確認した。[仮想入力](../../tools/abi/virtual_audio/README.md)に 730 Hz と 1,130 Hz を順に送り、86,400 フレームのテイクに無音や位相の飛びを検出しなかった。実際の排他取得は未検証。
- 同じ版の [C と .NET の試験](../../tools/abi/wine_report.md)では 110 プロセスが完走した。呼出記録があるのは C 1,223 件、.NET 1,218 件。各 35 件と 40 件は一括実行とソースからの推定。49 構造体は実行時、4 構造体は C のコンパイル時に照合した。別の編集窓試験で C 6 件、.NET 8 件が通過した。.NET の初回は Rosetta が `invalid gdt selector index 5` で終了し、同じバイナリで再試行した。
- [1f81f21](https://github.com/geekjapan/NDMS/commit/1f81f211ad67be683493c1c8671fa37ebf55986f) では、新規保存と履歴の取出しを、同名の保存先が直前に現れても上書きしないようにした。UTF-8 ロケールで保存 27 件、履歴 4 件、プロジェクト 30 件を確認し、速度試験 1 件は未実施。修正前に失敗した外部 WAV 取込 2 件も通った。CLI では分岐した履歴から別名で復元し、既存パスを指定した 3 回とも書き込みを拒否した。既存バンドルの置換には未対応。

## 初回の x64 クロスビルド

Rust 1.95.0、MinGW-w64 GCC/G++ 12.2.0、binutils 2.40 を使用した。Apple arm64 上の Docker で Linux arm64 コンテナを使い、x64 Windows GNU をターゲットにした。MinGW のパッケージは Debian Bookworm の公式リポジトリから一時ディレクトリに取得し、ビルドはネットワークなしで実行した。

検証対象は Git ツリー `2c3d797f3e8eaaddd356654015161b45575f7b98`。アーカイブを隔離ディレクトリに展開し、封印済みソースの 1135 ファイルと内容が一致することを確認した。検証用のソース変更なしで 5 実行ファイルと `nota_engine.dll` がリンクし、全 6 ファイルを PE32+ x86-64 と確認した。

コンパイラと Rust の `x86_64-pc-windows-gnu` 標準ライブラリを用意した隔離環境で実行する。C++ はワープ処理の Signalsmith をビルドするために必要。

```sh
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc-posix
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc-posix
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++-posix
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo +1.95.0 build --locked --offline --target x86_64-pc-windows-gnu \
  -p ndms-desktop -p ndms-cli -p ndms-plugin-host -p ndms-script-host -p ndms-ffi
```

GNU 版の `ndms.exe`、`ndms-desktop.exe`、`nota_engine.dll` は `libstdc++-6.dll` を読み込む。実行用コピーには、同じ MinGW ツールチェーンの `libstdc++-6.dll`、`libgcc_s_seh-1.dll`、`libwinpthread-1.dll` を実行ファイルと同じディレクトリに置いた。配布用の Windows セットアップは [MSVC ターゲット](../../packaging/README.md) を対象とする。

## Wine の合成データ試験

Ubuntu 24.04 amd64 の公式パッケージ Wine 9.0 と Xvfb を、Apple arm64 上のローカル Docker の一時コンテナで使用した。公式パッケージの取得と実行を別にし、実行側は `--platform linux/amd64 --network none --cpus 1 --rm` とした。検証時のローカル Ubuntu イメージは `sha256:8fd0e4d239be90fdaee179e6923f3135f0a65fd8c3e3aacea25de430895c31d3`。コンテナにマウントしたのは取得済みパッケージ、合成入力と実行ファイル、試験結果の書き出し先だけ。Wine の新規プレフィックスを毎回使用し、ホストの画面、音声機器、ユーザーディレクトリは渡していない。初回起動には RPCSS、32 ビット用 `rundll32.exe`、名前解決の診断が出た。以下の x64 オフライン試験は完了した。

| 試験 | 結果 |
| --- | --- |
| C ABI のオフライン MIDI レンダー | `nota_engine.dll` を読み込み、合成 MIDI から出力を生成。PCM の二乗和は 0.78153268。 |
| C ABI の ASIO サンプル形式変換 | `nota_asio_selftest` を呼び出し、合成データの変換試験が成功した。ASIO ドライバーと機器への接続は未実施。 |
| CLI で合成 WAV を取り込み、別名保存、再読込、書き出し | 保存前後のトラック情報が一致。48 kHz、ステレオ 480 フレームを生成し、ピークは 0.23976874。 |
| Core DNA の合成 `source.nota` | 48 kHz、ステレオ 8192 フレームを f32le で生成。ブロック長 64、128、512 フレームのすべてで旧版の参照 PCM とバイト単位で一致した。 |
| デスクトップのバージョン表示と起動 | `ndms-desktop.exe --version` は `ndms-desktop 0.1.0` を返した。合成プロジェクトを渡して起動し、Xvfb に 1352 × 872 の `NDMS` ウィンドウがマップされたことを X11 から確認した。 |

実行したファイルと出力の SHA-256 は次のとおり。

| ファイル | SHA-256 |
| --- | --- |
| `ndms.exe` | `39f495e7b707404781ecfce29d4ba0373567906dffecbb09bf7691fee594b709` |
| `ndms-desktop.exe` | `ed025293ba67332acada479bf8e356f1978a824ec3ec3c7872af2ba1162876ce` |
| `ndms-plugin-host.exe` | `0f27ffda9e0763d221f54237fee1d16ea5255985f4481f8d8bcbe53233a32aab` |
| `ndms-plugin-scan.exe` | `5663ab1c599b3abc87a6def2e88a60eb9ff00162731bc4df2ca8678eadd238a6` |
| `ndms-script-host.exe` | `9b67d48095e9ed0a420d1d1b7355ddfcca62fce59daa09b63e3d68abb1418e41` |
| `nota_engine.dll` | `563f27e6fdb0061a2c15e569b447c831a9d76b96df2e2269fa4f372a901a3541` |
| `abi-smoke.exe` | `29ab9e8bf96a96d2b1b623b5bf03f40c38f269f4e1c819a57f1bc0c61775d376` |
| `asio-format-smoke.exe` | `f7259aa558be10de8194085be1b004a7658569c2e6ef1a3311174a6c8fa99491` |
| 480 フレームの出力 WAV | `7ed582cbe5a89b5cc22f910e708c71b206b8a5baeea612771a5d385bc82fda68` |
| Core DNA の出力 f32le と旧版の参照 PCM | `5c081eeb97f575502e57e1e36c19d66d6b9f68be2ea49112d9319a9920b4a754` |

### 再現手順

1. Ubuntu の署名済みパッケージから `wine64`、`xvfb`、`xauth` と依存パッケージを取得して一時ディレクトリに置く。ネットワークなしの amd64 コンテナで取得済みの `.deb` を `dpkg -i` で導入する。ホストにはインストールしない。
2. `WINEARCH=win64` と新規の `WINEPREFIX` を設定し、`xvfb-run --auto-servernum --server-args='-screen 0 1400x950x24 -nolisten tcp'` の内側で `wine64 wineboot.exe -u` を実行する。新規プレフィックスの `dosdevices/z:` を取り除き、合成素材と実行ファイルを `C:\ndms-test` にコピーする。設定とデータの保存先もその試験ディレクトリの下に指定する。
3. `C:\ndms-test` を作業ディレクトリにして、`wine64 'C:\ndms-test\ndms.exe' new source.nota --audio impulse.wav` で新規作成し、`inspect source.nota`、`save-as source.nota copy.nota`、`inspect copy.nota`、`render copy.nota output.wav --frames 480` の順に実行する。入力の `impulse.wav` は 48 kHz の合成インパルスを使用する。実行と片付けを一時コンテナの中で完結させる。
4. [合成プロジェクト](../../tests/reference/source.nota) を `C:\ndms-test\core-source.nota` にコピーする。同じコンテナの中で `ndms.exe render core-source.nota core-128.f32le --format f32le --rate 48000 --frames 8192 --block-size 128` を実行し、64、512 フレームでも出力先を変えて繰り返す。各出力を [旧版の参照 PCM](../../tests/reference/offline128.f32le) と `cmp` で比較する。
5. ASIO の形式変換を再試験する場合は、固定版 `nota/nota_engine.h` の親ディレクトリを `-I` に渡し、[C プローブ](../../tools/abi/groups/asio_portable/probe.c) と Windows DLL を `x86_64-w64-mingw32-gcc-posix` でリンクする。生成したプローブを同じ Wine 環境で実行し、終了コードと `call nota_asio_selftest` の出力を確認する。
6. 同じ Xvfb 上で `ndms-desktop.exe --version` を実行し、続いて `ndms-desktop.exe core-source.nota` を起動する。X11 から `NDMS` ウィンドウの寸法と表示状態を読み取る。試験後は一時プレフィックスの Wine プロセスを終了し、コンテナを破棄する。

## VST2 と VST3 の保存後に編集を再開する

[f84b227](https://github.com/geekjapan/NDMS/commit/f84b22738a631e441521f60627e86ebae6e5406e) の Windows x64 版を Wine 9 の隔離画面で実行した。[再読込試験](../../tools/abi/portable_editor_probe.md)で自作 VST2 と VST3 を保存し、エンジンを初期化した。再読込直後の無許可起動は拒否された。再承認後にゲイン 0.25 と出力が戻り、再表示した編集窓から 0.75 に変更できた。終了時の子プロセスは 0 件だった。

別の試験では、承認済みエフェクトの出力が元信号の半分になる検査が一度失敗した。試験環境を分けて再実行すると、この項目を含む 16 組が通過した。初回の不一致の原因は特定できていない。Windows 実機での確認は残る。
