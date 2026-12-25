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

`result.json` に固定コミット、ソースアーカイブ・アセンブリ・ネイティブライブラリ・CLI の SHA-256、PCM の比較結果を記録する。`--ndms-ref` はビルド元として渡されたコミットを記録し、CLI の実行前後の SHA-256 はその場で計算する。ログと生成物は `--output` に残る。
