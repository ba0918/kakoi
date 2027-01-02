# kakoi用のAppArmorプロファイルの提供

## Context

Ubuntu 24.04以降は `kernel.apparmor_restrict_unprivileged_userns` が既定で1で（`docs/getting-started.md` の記述による）、プロファイルを持たないプログラムがuser名前空間を作ると、その中のケーパビリティを拒否される。
これまでの案内は、filteredにはこの制限をsysctlで外すことを求めていた（[2026-09-24の観察](./2026-09-16-kakoi-net-evidence.md)は、kakoiとpasta用のプロファイルを後続としていた）。
利用者は、制限を全体で外さずにkakoiを動かすために、kakoi用のAppArmorプロファイルを設計して提供できないかを尋ねた。

制限が有効でUbuntuのbwrap用プロファイル（`bwrap-userns-restrict`）が読み込まれたUbuntu 26.04（AppArmor 5.0.2）で、次を観測した。プロファイルは `abi <abi/4.0>` で書き、sudoで一時的に読み込んだ。

| 起動 | プロファイルなし | filtered用 | ネスト用 |
|---|---|---|---|
| host | 成功 | 成功 | 成功 |
| filtered | 125で停止 | 成功 | 成功 |
| 隔離の中で `bwrap` | 内側が1で停止 | 内側が1で停止 | 成功 |
| 隔離の中で `unshare -Ur` | 失敗 | 失敗 | 成功 |
| filteredの中で `bwrap` | 試していない | 試していない | 成功 |

- プロファイルなしのfilteredは、kakoi自身が `unprivileged_userns` へ移されて `sys_admin` を拒否されていた。
- filtered用で起動した `bwrap` のラベルは `bwrap` で、隔離の中のコマンドの拒否はすべて `unpriv_bwrap` が出していた。隔離の中のコマンドのラベルは `bwrap//&kakoi//&unpriv_bwrap` だった。
- filtered用は、pastaにプロファイルを当てないまま成功した。pastaは `docs/pasta.md` の手順でホーム配下に入れたもので、この環境の `/etc/apparmor.d/` にpastaとnftを対象にするプロファイルは無かった。
- 2種類のプロファイルは `apparmor_parser -Q` の構文検査を通った。同じ名前のプロファイルを読み込み直すと、カーネルログに `profile_replace` が記録された。
- filtered用のkakoiが起動した、自分のプロファイルを持たないプログラムは、kakoiの許可を引き継いだ。`PATH` の先頭に置いた偽の `pasta`（シェルスクリプト）のラベルは `kakoi (unconfined)` で、そこからの `unshare -Ur id -u` は0を返した。kakoiは `pasta` と `nft` を `PATH` から探す。
- 制限を受けない同じ利用者のプログラムは、`strace` でkakoiを `ptrace` できた。AppArmorの拒否は出なかった。
- filtered用は、対象パスを `/usr/local/bin/kakoi` にした形と、miseの配置先（`@{HOME}/.local/share/mise/installs/github-ba0918-kakoi/*/kakoi`）にした形の両方で成功した。
- ネスト用では、隔離の中で起動した `dig`（Ubuntuが専用のプロファイルを付けている）のラベルが `dig//&kakoi-nested` だった。ネスト用のプロファイル名での拒否は、カーネルログに見つからなかった。
- 組み込みの既定のプロファイルで起動した隔離の中からは、miseの配置先に書き込めなかった。
- ネスト用の最初の試作は、起動したもの全部に同じプロファイルだけを引き継がせる形だった。この形では、隔離の中の `dig` のラベルが `kakoi-nested` だけになり、`dig` 自身のプロファイルが外れた。隔離の外の `dig` のラベルは `dig` だった。
- ネスト用の表の結果は、プロファイル名を `kakoi-nested` にした試作で観測した。その後、仕様で決めた最終の形（プロファイル名 `kakoi`、対象パスをmiseの配置先に書き換えたもの）を読み込み、host、filtered、隔離の中の `bwrap --unshare-all`、filteredの中の `bwrap`、`unshare -Ur` が成功し、隔離の中の `dig` のラベルが `dig//&kakoi` になることを観測した。この間にカーネルログへ出た拒否は、プロファイルを当てていない別の場所のkakoiの1件だけだった。
- 実装の段階で、実装の担当がUbuntu 24.04の `apparmor` パッケージ（4.0.1）から取り出したパーサで2種類の構文検査をした。filtered用は、Ubuntu 26.04同梱の `ch-run` に倣って入れていた `@{exec_path} mr,` の行で「変数が宣言されていない」というエラーになり、その行を外すと通った。ネスト用は通った。この変数はAppArmor 5.0で加わったものである。
- `@{exec_path} mr,` の行を外したfiltered用を観測した環境で読み込み、filteredが成功し、隔離の中の `bwrap` と `unshare -Ur` が `unpriv_bwrap` に拒否され、kakoiのラベルが `kakoi (unconfined)`、隔離の中のコマンドのラベルが `bwrap//&kakoi//&unpriv_bwrap` になることを観測した。
- 観測した環境のUbuntu同梱のプロファイル（`bwrap-userns-restrict`、`ch-run`、`buildah`）は `abi <abi/5.0>` を指定していた。
- `docs/security.md` の信頼境界の節は、ホストを信頼する側とし、kakoiが起動時の `PATH` と、そこで見つけた `bwrap`、`pasta`、`nft` を信頼すると書いている。
- この環境の `/etc/apparmor.d/` にあるuser名前空間を許可するプロファイルは、どれもUbuntuの `apparmor` パッケージが入れていた。`bubblewrap` パッケージはプロファイルを含んでいなかった。

## Agreements

- A1 隔離の中で自前のサンドボックスを作るコマンド（隔離の中の `bwrap`）が通るプロファイルも、今回の範囲に含める。
  - why: 利用者が選んだ。このプロファイルを入れると、kakoi経由で起動したコマンドがuser名前空間の中のケーパビリティを得られることは、選択肢の説明として示した。
  - decided_by: 利用者
- A2 提供するプロファイルの対象パスは `/usr/local/bin/kakoi` を標準にする。miseの配置先（ホーム配下）を対象にする形も、制限が弱くなることを明記して案内する。（A19で改めた。Revisionsを参照）
  - why: AppArmorは実行ファイルのパスでプロファイルを当てる。ホーム配下は本人が書き込めるので、同じ利用者で動くプログラムは、そのパスにバイナリを置けば制限を外せる。root所有のパスなら置き換えにsudoが要るが、miseで更新するたびにコピーし直す手間がかかる。どちらを取るかを利用者ごとに選べるようにする。
  - decided_by: 利用者
- A3 プロファイルはリポジトリ内のファイルとして置き、`docs/getting-started.md` で取得と読み込みの手順を案内する。CIはそのファイルを読み込んで試す。
  - why: CLIの呼び出しの形（REQ-250）と配布物の契約（REQ-387）を変えずに済み、CIが試す内容と利用者に届く内容が同じファイルになる。プロファイルに版ごとに変わる内容は無い。
  - decided_by: 利用者
- A4 プロファイルが何を許可するか、どの起動が通るか、どう確かめるかをIRの要件として書く。
  - why: `PROJECT.md` はIRを製品・実装・検証・リリースの要件の正本としていて、公開文書と配布物の要件は既にIRにある。
  - decided_by: 利用者（推奨を採用）
- A5 filtered用とネスト用の2つのプロファイルを提供する。違いを案内し、利用者が片方を選んで入れる。
  - why: ネストが要らない利用者は、隔離の中のコマンドへの制限を残したままfilteredを使える。自前のサンドボックスを持つコマンドを使う利用者だけがネスト用を選ぶ。
  - decided_by: 利用者
- A6 リポジトリの `apparmor/kakoi`（filtered用）と `apparmor/kakoi-nested`（ネスト用）を置く。利用者はkakoiを `/usr/local/bin/kakoi` に置き、片方のファイルを `/etc/apparmor.d/kakoi` に入れて `apparmor_parser -r` で読み込む。ホーム配下を対象にする場合は、導入前に対象パスの1行を書き換える。取り外しは `apparmor_parser -R` とファイルの削除で行う。（導入の手順はA20で改めた。Revisionsを参照）
  - why: ファイルの名前と置き場所、導入先、利用者が打つコマンドは聞かずに決めたので、実例を示して確認した。利用者はその形を受け入れた。
  - decided_by: 利用者
- A7 pasta用のプロファイルは提供しない。
  - why: プロファイルをkakoiにだけ当てた状態で、ホーム配下のpastaのままfilteredが起動した。kakoiが起動した、自分のプロファイルを持たないプログラムはkakoiの許可を引き継ぐ。
  - decided_by: LLM（利用者の委任）
- A8 プロファイルの `abi` 指定は4.0にする。
  - why: 観測した環境で、この指定の2種類とも構文検査と読み込みが通った。Ubuntu 24.04のAppArmorは4.0.1で、そのパーサでも、この指定の2種類（filtered用は `@{exec_path} mr,` の行を外した形）の構文検査が通った。Ubuntu 24.04で読み込んだ動作は観測しておらず、U1のとおりCIで確かめる。
  - decided_by: LLM（利用者の委任）
- A9 ホーム配下を対象にする形は、別のファイルにせず、プロファイルの対象パスの1行を書き換える手順として案内する。（A19で、すべての利用者の手順に改めた。Revisionsを参照）
  - why: 違いは対象パスの1行だけで、ファイルを分けても許可する内容は変わらない。
  - decided_by: LLM（利用者の委任）
- A10 2種類のプロファイルは同じ名前 `kakoi` にし、導入先も同じ `/etc/apparmor.d/kakoi` にする。
  - why: 同じ名前のプロファイルを読み込むと前のものが置き換わることを、カーネルログの `profile_replace` で観測した。同じパスに2つが同時に当たる状態を作れなくなる。
  - decided_by: LLM（利用者の委任）
- A11 filtered用は、Ubuntuのbwrap用プロファイル（`bwrap-userns-restrict`）と一緒に使うものとして書く。
  - why: filtered用で起動した `/usr/bin/bwrap` はUbuntuのbwrap用プロファイルへ移り、隔離の中のコマンドを制限していたのはそのプロファイルだった。bwrap用プロファイルが無い状態での動作は試していない。Ubuntu 24.04では利用者がそれを読み込む必要がある。
  - decided_by: LLM（利用者の委任）
- A12 ネスト用は、kakoiとkakoiが起動したプログラムにuser名前空間とその中のケーパビリティを許可する。自分のプロファイルを持つプログラムにはそのプロファイルを重ねたまま残し、`/usr/bin/bwrap` だけをUbuntuのbwrap用プロファイルへ移さない。
  - why: 最初の試作は、起動したもの全部に同じプロファイルを引き継がせる形で、隔離の中の `dig` が自身のプロファイルを失っていた。sysctlで制限を外した状態では各プログラムのプロファイルが残るので、それより緩かった。直した形では `dig` のプロファイルが残り、隔離の中の `bwrap` も通った。
  - decided_by: LLM（利用者の委任）
- A13 kakoiが出す診断は変えない。
  - why: 名前空間を作れないときの表示は `docs/getting-started.md` が既に引用して案内している。プロファイルの案内を同じ節に足せば届く。
  - decided_by: LLM（利用者の委任）
- A14 sysctlで制限を外す方法の案内は残す。
  - why: プロファイルを入れられない利用者の手段になり、決めた内容と食い違わない。
  - decided_by: LLM（利用者の委任）
- A15 CIの既存の `userns-restriction` ジョブを広げて、制限を有効にしたまま、リポジトリのプロファイルを読み込んだ状態の起動を試す。CIでは対象パスをビルドしたkakoiの場所に書き換えて読み込む。
  - why: このジョブは既にUbuntu 24.04で、制限の有無とbwrap用プロファイルの読み込みを切り替えて起動を試している。対象パスを書き換える手順は、利用者に案内するものと同じである。
  - decided_by: LLM（利用者の委任）
- A16 `docs/security.md` の既知の隙間の表（TBL-160）には項目を足さない。ネスト用を入れるとkakoi経由で起動したコマンドがuser名前空間の中のケーパビリティを得られることと、A18の限界は、`docs/getting-started.md` に書く。
  - why: 表はkakoiの隔離そのものの隙間を載せている。プロファイルで変わるのは、Ubuntu側の制限がホスト側のプログラムと隔離の中に及ぶかどうかである。
  - decided_by: LLM（利用者の委任）
- A17 `README.md` と `docs/pasta.md` にある「filteredには制限を外す必要がある」という記述を、プロファイルの案内に合わせて直す。REQ-434の確かめ方もそれに合わせる。
  - why: どちらも `docs/getting-started.md` の同じ節を指して同じ内容を書いていて、直さないと決めた内容と食い違う。
  - decided_by: LLM（利用者の委任）

- A18 filtered用の中身は変えずに提供する。`docs/getting-started.md` に、隔離の中のコマンドには制限が効くが、kakoiを踏み台にするホスト側の同じ利用者のプログラムは防げないことを書く。
  - why: 仕様を書いた後の確認で、ホスト側の同じ利用者のプログラムが、偽の `pasta` を `PATH` に置く方法でuser名前空間の許可を得られると分かった。同じ利用者のプログラムはkakoiを `ptrace` でき、AppArmorはそれを拒否しなかった。対象パスがroot所有かどうかに関係なく成り立つ。kakoiはホスト側を信頼する（`docs/security.md` の信頼境界）ので、これはkakoiが守る範囲の外である。filtered用では、隔離の中のコマンドが制限を外せないことは保たれている。
  - decided_by: 利用者
- A19 kakoiをroot所有の場所へコピーする手順は求めない。ファイルの対象パスは `/usr/local/bin/kakoi` のまま置き、導入時に自分のkakoiの場所（miseの配置先を含む）へ書き換える手順を標準として案内する。
  - why: A2でroot所有のパスを標準にした理由（置き換えにsudoが要るので制限を外せない）は、A18の観測で成り立たなくなった。root所有の場所へ置いて防げるのは、ホスト側のプログラムが対象のパスにバイナリを置くことだけで、kakoiが信頼する側の話である。手間だけが残る。
  - decided_by: 利用者
- A20 利用者は片方のファイルを取得し、対象パスの1行を自分のkakoiの場所に書き換えてから、`/etc/apparmor.d/kakoi` に入れて `apparmor_parser -r` で読み込む。miseで入れた場合の対象パスは `@{HOME}/.local/share/mise/installs/github-ba0918-kakoi/*/kakoi` とする。`/usr/local/bin/kakoi` に置いた場合は書き換えない。取り外しは `apparmor_parser -R` とファイルの削除で行う。
  - why: A19で利用者が打つコマンドが変わったので、改めた手順の実例を示して確認した。利用者はその形を受け入れた。版の部分を `*` にすると、kakoiを更新しても書き換え直さずに済む。
  - decided_by: 利用者
- A21 filtered用は、Ubuntuが同梱するuser名前空間用のプロファイルと同じ形にする。制限しないことを宣言したプロファイルにuser名前空間の許可だけを足し、実行の遷移を定める規則を書かない。
  - why: 観測した環境のUbuntu同梱のプロファイル（`ch-run`、`buildah`）がこの形だった。この形でfilteredが通り、`bwrap` がUbuntuのbwrap用プロファイルへ移ることを観測した。
  - decided_by: LLM（利用者の委任）

## Rejected

- R1 今回はfilteredだけにして、隔離の中の `bwrap` は扱わない。
  - why: A1のとおり。
  - decided_by: 利用者
- R2 隔離の中の `bwrap` を通すプロファイルは今後も提供しないと仕様に書く。
  - why: A1のとおり。
  - decided_by: 利用者
- R3 root所有のパスだけを対象にし、ホーム配下の形は提供しない。
  - why: A19のとおり。最初はA2の理由で見送った。
  - decided_by: 利用者
- R5 kakoiがプロファイルを標準出力に書き出す呼び出しの形を足す。
  - why: A3のとおり。CLIの呼び出しの形（REQ-250）を変えない。
  - decided_by: 利用者
- R6 リリースの書庫にプロファイルを同梱する。
  - why: A3のとおり。配布物の契約（REQ-387）を変えない。miseで入れた利用者には届かない。
  - decided_by: 利用者
- R7 文書にプロファイルの全文を載せるだけにする。
  - why: A3のとおり。文書の内容とCIが試す内容をそろえる仕組みが別に要る。
  - decided_by: 利用者
- R8 IRには書かず、文書とCIの変更だけにする。
  - why: A4のとおり。
  - decided_by: 利用者（推奨を採用）
- R9 ネスト用のプロファイルだけを提供する。
  - why: A5のとおり。
  - decided_by: 利用者
- R10 filtered用のプロファイルだけを提供する。
  - why: A5のとおり。
  - decided_by: 利用者
- R11 ネスト用を、起動したもの全部に同じプロファイルを引き継がせる形にする。
  - why: A12のとおり。隔離の中のプログラムが自身のプロファイルを失う。
  - decided_by: LLM（利用者の委任）
- R12 kakoiが起動できるプログラムをroot所有のパスに限り、`ptrace` も拒否する形で、ホスト側のプログラムからの回避を塞ぐ。
  - why: A18のとおり。kakoiが信頼する側を相手に防御を足すことになり、目的に合わない。pastaとnftをroot所有の場所に置く手順も増える。
  - decided_by: 利用者
- R13 filtered用の提供をやめる。
  - why: A18のとおり。隔離の中のコマンドが制限を外せないことは保たれている。
  - decided_by: 利用者
- R14 kakoiをroot所有の場所へコピーする手順を標準のままにする。
  - why: A19のとおり。
  - decided_by: 利用者

## Undecided

- U1 Ubuntu 24.04（AppArmor 4.0）で2種類のプロファイルが動くか。Ubuntu 26.04でしか観測していない。動かなければ、プロファイルの書き方か、仕様が起動の結果を約束する対象を改めるために相談に戻る。
  - decides: CIの結果を見て実装の担当が報告する
  - related: A8, A11, A15
- U2 ネスト用の下で、隔離の中のkakoiが `--nested=isolate` で隔離を作れるか。2回試し、どちらもkakoiがポリシーを検査する段階で止まり、プロファイルの確認に至らなかった。
  - decides: 実装時の試験の結果を見て実装の担当が報告する
  - related: A12
- U3 `/etc/apparmor.d/` に置いたプロファイルが再起動後に自動で読み込まれること。観測した環境では再起動して試していない。
  - decides: 利用者
  - related: A20
- U4 Ubuntuのbwrap用プロファイルを読み込まずにfiltered用だけを入れた状態での動作。試していない。`bwrap` がkakoiの許可を引き継ぎ、隔離の中のコマンドがケーパビリティを得られる状態になると推測している。案内ではbwrap用プロファイルを読み込む手順を先に置く。
  - decides: 利用者（実装の担当がCIで観測できた場合は、その結果を報告する）
  - related: A11
- U5 ディストリのpasta（`/usr/bin/pasta`）がAppArmorのプロファイルを持つ場合に、filtered用とネスト用の下でfilteredが通るか。観測したのは `docs/pasta.md` の手順でホーム配下に入れたpastaだけである。
  - decides: 報告があったときに利用者
  - related: A7

## Revisions

- 2027-01-02 A19でA2の「`/usr/local/bin/kakoi` を標準にする」を改め、自分のkakoiの場所に合わせる形を標準にした。A2の「ホーム配下を対象にする形は、制限が弱くなることを明記して案内する」は取り下げた。A18の観測で、root所有のパスでも同じ方法で許可を得られると分かったためである。R4（ホーム配下を標準の対象にする）は、A19で採用したので見送りから外した。
- 2027-01-02 A20でA6の導入手順を改め、kakoiを `/usr/local/bin/kakoi` に置く手順をやめた。ファイルの名前と導入先は変わらない。
- 2027-01-02 A19でA9の「ホーム配下を対象にする場合の手順」を、すべての利用者の標準の手順に改めた。別のファイルに分けないことは変わらない。
- 2027-01-02 A8の理由を改めた。「Ubuntu同梱のbwrap用プロファイルも4.0を指定している」は誤りで、観測した環境の同梱プロファイルは5.0を指定していた。4.0にする根拠は、Ubuntu 24.04のパーサ（4.0.1）で構文検査が通ったことである。決めた内容は変わらない。
- 2027-01-02 filtered用から `@{exec_path} mr,` の行を外した。Ubuntu 24.04のパーサがこの変数を解釈できないためである。A21の形（制限しないことを宣言し、user名前空間の許可だけを足す）は変わらない。
