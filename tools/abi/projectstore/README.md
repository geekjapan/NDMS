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
