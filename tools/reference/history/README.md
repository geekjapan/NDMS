# P06 履歴版の実保存バンドルを比較する

macOS arm64、Xcode コマンドラインツール、CMake、.NET 10 SDK、Python 3.11 以降を使う。Nota のソースを次のコミットでローカルに用意する。

| 用途 | ソース | 保存形式 |
| --- | --- | --- |
| 履歴版 | [Nota v0.63.1](https://github.com/geekjapan/nota/tree/v0.63.1) `f556e2ad5ef309a31ab4ed259e1b585aee3d8b10` | v38 |
| 再読込の基準版 | [固定版 Nota](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7) `ea4778c2d0b1048340542d955fdaec28642636e7` | v39 |

両チェックアウトの `HEAD` を指定コミットに合わせ、ネイティブと .NET のソースおよび `assets/manual/manual-index.json.gz` をローカルに取得しておく。プローブは固定 Git オブジェクトから必要なファイルを作業ディレクトリへコピーしてビルドする。部分クローンの未取得オブジェクトは事前に取得する。

```sh
mkdir "$OUTPUT"
python3 -B tools/reference/history/run.py \
  --historical-source "$NOTA_V0631" \
  --pinned-source "$NOTA_PINNED" \
  --ndms-source "$NDMS_CHECKOUT" --ndms-ref "$NDMS_BUILD_COMMIT" \
  --rust-cli "$NDMS_RELEASE_CLI" --output "$OUTPUT"
```

`--output` はいずれのチェックアウトにも含まれない空ディレクトリを指定する。依存パッケージの取得先は、Nota の CMake 定義と NuGet の公開フィードに従う。既に用意した依存関係は `--native-cache`（`_cpm` と `_deps` のあるネイティブビルドディレクトリ）と `--nuget-cache`（NuGet パッケージディレクトリ）で渡せる。プローブはこれらを出力ディレクトリ内へコピーして使う。

両版の `ProjectStore.Save` で、同じ合成インパルス WAV を2回配置した `.nota` を新規作成する。NDMS で名前変更と音量変更を別々に保存し、固定版の `ProjectStore.Load` と NDMS の出力を48 kHz・8,192ステレオフレームで照合する。原本のハッシュ、UID、WAV の重複排除とバイト一致、再読込の警告も検査する。

履歴の相互運用も同じ合成 WAV で検証する。NDMS で A を保存し、A を親とする B と C を記録する。固定版 Nota の `ProjectHistory.Read` が親と HEAD を読めることを確認し、別々の複製で `ProjectHistory.Checkout` を実行する。B と C の復元結果はマニフェスト・付随 JSON・WAV のバイト、および 8,192 ステレオフレームの Float32 PCM で照合する。逆方向は Nota で B を親とする D を作成し、C を作業状態にしてから NDMS で D を復元する。Nota が履歴の変更要約を補完した場合は、複製上で書き換わったファイルを記録する。

`result.json` に固定コミット、ソースアーカイブ・アセンブリ・ネイティブライブラリ・CLI の SHA-256、PCM の比較結果を記録する。`--ndms-ref` はビルド元として渡されたコミットを記録し、CLI の実行前後の SHA-256 はその場で計算する。ログと生成物は `--output` に残る。

## 旧形式をマネージドライターで検証する

[固定コミット一覧](legacy-versions.json) の v18〜v35、v37〜v39 を対象に、各版の `ProjectService.Save` で合成 MIDI クリップを含むバンドルを作る。NDMS で無編集コピーと音量変更コピーを保存し、両方を固定版 v39 の `ProjectService.Load` で再読込する。音量、ノート、テンポ、名前、Unicode を含む未知フィールドを検査する。NDMS が出力する 48 kHz・65,536 ステレオフレームの Float32 PCM は、無編集コピーで原本との完全一致、音量変更コピーで指定した音量比どおりに波形が変わることを確認する。全出力で有限かつ無音でないことを検査し、原本のファイルハッシュが変わっていないことも確認する。

.NET 10 SDK、Python 3.11 以降、Git、ビルド済みの NDMS CLI を使う。`NOTA_HISTORY` に一覧のコミットと必要なツリー・ブロブをすべて保持するローカル Nota リポジトリを指定する。Git の作業ツリーや HEAD の切り替えは不要。`NUGET_PACKAGES_OFFLINE` には固定コミットの復元に必要なパッケージを事前に格納した NuGet パッケージディレクトリを指定する。ローカルに必要なオブジェクトやパッケージがない場合はエラーになる。

```sh
OUTPUT=$(mktemp -d)
python3 -B tools/reference/history/legacy.py \
  --nota-source "$NOTA_HISTORY" \
  --ndms-source "$NDMS_CHECKOUT" --ndms-ref "$NDMS_BUILD_COMMIT" \
  --rust-cli "$NDMS_RELEASE_CLI" --nuget-cache "$NUGET_PACKAGES_OFFLINE" \
  --output "$OUTPUT"
```

`--output` は入力ディレクトリの外にある、空のプライベートディレクトリを指定する。MSBuild と NuGet はそこに展開したソースとパッケージを使う。成功時の `legacy-result.json` には参照コミット、ソースアーカイブ・アセンブリ・NDMS CLI の SHA-256、原本とコピーのファイルハッシュ、PCM のハッシュを記録する。`--ndms-ref` は渡した CLI のビルド元として利用者が申告する完全なコミット ID で、CLI 本体の SHA-256 は実行前後に計算する。

検証範囲はこの合成 MIDI プロジェクトの保存と再読込、および NDMS のレンダー。旧版 Nota のネイティブ音声出力と、一覧にない v1〜v17・v36 は対象外。
