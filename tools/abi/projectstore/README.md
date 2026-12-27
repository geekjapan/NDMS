# 元の ProjectStore による Save As 検証

macOS arm64 と .NET 10 SDK を使います。`--managed-dir` には固定リビジョンの Nota からビルドした `Nota.Engine.dll`、`Nota.Application.dll`、`Nota.Infrastructure.dll` がそろったディレクトリを指定します。

```sh
out=$(mktemp -d)
python3 tools/abi/projectstore/run.py \
  --library target/release/libnota_engine.dylib \
  --managed-dir /path/to/original/managed/assemblies \
  --output "$out"
```

リポジトリ内の合成バンドルを作業用ディレクトリにコピーします。元の .NET `ProjectStore` で読み込み、トラック名を更新して Save As し、再度読み込みます。保存前と再読込後に各 8,192 ステレオフレームを 48 kHz、128 フレーム単位でレンダーし、両方の PCM を固定参照データとバイト単位で照合します。UID、トラック名、バンドル形式 v39、複製元ファイルのハッシュも確認します。

`result.json` に合否、終了した段階、欠落した ABI シンボル、PCM とライブラリの SHA-256、実際に読み込んだ dylib のパスが残ります。ビルドログと .NET の標準出力・エラー出力も同じディレクトリに残ります。

## NDMS の保存コピーを Nota 0.42.1 で開く

`--ndms` に NDMS の CLI、`--original-capture` に固定リビジョンのネイティブライブラリを記録した `capture.json`、`--dotnet-root` に既存の .NET 10 SDK の実ディレクトリを指定します。旧ライブラリのパスとハッシュは `capture.json` と照合します。`--managed-dir` には同じリビジョンからビルドした未改変の .NET アセンブリを指定します。

```sh
out=$(mktemp -d)
python3 tools/abi/projectstore/rollback.py \
  --ndms target/release/ndms \
  --managed-dir /path/to/original/managed/assemblies \
  --original-capture /path/to/reference/capture.json \
  --dotnet-root /path/to/dotnet/sdk/root \
  --output "$out"
```

NDMS CLI で合成バンドルを二度 Save As します。旧版の `ProjectStore` で最新版を読み、旧版の `ProjectHistory` で初版と最新版を順に復元します。トラック、テンポ、パン則、組み込み Utility のバイパスとパラメーター、設定ファイル、履歴の親子関係とメモを検証します。両版のレンダーを固定参照から算出した PCM とバイト単位で照合します。

`rollback.json` に旧ライブラリの読込先、比較した各実行物、保存コピーと各 PCM の SHA-256 が残ります。SDK、ホーム、ビルド結果、設定、検証用バンドルは出力先に隔離されます。復元用の NuGet ソースは空です。検証はヘッドレスのオフラインレンダーで実行します。
