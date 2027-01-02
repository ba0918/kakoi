# AppArmorプロファイルの提供

非特権のuser名前空間の制限（"kernel.apparmor_restrict_unprivileged_userns" が1）が有効なUbuntuで、制限を全体で外さずにkakoiを動かすためのAppArmorプロファイルと、その導入の案内を定義する。

## Requirements

### REQ-487: 提供するプロファイルのファイル

- kind: ubiquitous
- source: docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A3, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A5, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A6, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A8, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A10, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A19
- verification: review
- how_to_verify: リポジトリに "apparmor/kakoi" と "apparmor/kakoi-nested" があり、どちらも "abi <abi/4.0>" を指定し、プロファイル名が "kakoi" で、対象パスが "/usr/local/bin/kakoi" の1つだけであることを読んで確かめる。"apparmor_parser -Q" で2つのファイルの構文検査が通ることを確かめる。

リポジトリの "apparmor/kakoi" にfiltered用、"apparmor/kakoi-nested" にネスト用のAppArmorプロファイルを置く。2つは "abi <abi/4.0>" を指定し、プロファイル名を "kakoi"、ファイルに書く対象パスを "/usr/local/bin/kakoi" とする。2つは同じプロファイル名なので、片方を読み込むと、読み込んであったもう片方は置き換わる。2つのファイルの名前、プロファイル名、ファイルに書く対象パスは契約である。

### REQ-488: filtered用が許可する範囲

- kind: ubiquitous
- source: docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A5, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A11, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A18, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A21
- verification: review
- how_to_verify: "apparmor/kakoi" を読み、対象パスのkakoiにuser名前空間の作成を許可し、ほかの操作を制限しない形であること、実行の遷移を定める規則が無いことを確かめる。CIの "userns-restriction" ジョブで、制限を有効にしてUbuntuのbwrap用プロファイルとfiltered用を読み込んだ状態の隔離の中から "unshare -Ur" を実行し、失敗することを観測する。

filtered用は、対象パスのkakoiにuser名前空間の作成を許可し、ほかの操作を制限しない。実行の遷移を定める規則を持たないので、kakoiが起動したプログラムのうち、自分のAppArmorプロファイルを持たないものはこの許可を引き継ぎ、持つものは自分のプロファイルへ移る。Ubuntuのbwrap用プロファイル "bwrap-userns-restrict" を読み込んであり、kakoiが使う "bwrap" が "/usr/bin/bwrap" のとき、"bwrap" はそのプロファイル（ラベル "bwrap"）へ移り、隔離の中のコマンドはuser名前空間の中のケーパビリティを得られない（拒否するのはラベル "unpriv_bwrap"）。この状態はbwrap用プロファイルが保つので、filtered用はそれと合わせて使う。ホスト側で動くプログラムは、信頼する側であり、制限しない。

### REQ-489: ネスト用が許可する範囲

- kind: ubiquitous
- source: docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A1, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A5, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A12
- verification: review
- how_to_verify: "apparmor/kakoi-nested" を読み、user名前空間の作成とケーパビリティを許可していること、実行の規則が、自分のプロファイルを持つプログラムにはそのプロファイルをこのプロファイルに重ね、持たないプログラムにはこのプロファイルを引き継がせ、"/usr/bin/bwrap" にだけ、Ubuntuのbwrap用プロファイルがあってもこのプロファイルを引き継がせる形であることを確かめる。CIの "userns-restriction" ジョブで、制限を有効にしてUbuntuのbwrap用プロファイルとネスト用を読み込み、ジョブが用意した試験用のAppArmorプロファイルを当てたプログラムを隔離の中で起動し、そのプログラムの "/proc/self/attr/current" が試験用のプロファイルの名前を含むことを観測する。同じ状態の隔離の中で "unshare -Ur" を実行し、成功することを観測する。

ネスト用は、対象パスのkakoiと、kakoiが起動した、自分のAppArmorプロファイルを持たないプログラム（隔離の中のコマンドを含む）に、user名前空間の作成とその中のケーパビリティを許可する。自分のプロファイルを持つプログラムには、そのプロファイルを重ねたまま残し、そのプロファイルが許可しない操作は許可しない。"/usr/bin/bwrap" だけは、Ubuntuのbwrap用プロファイルへ移さず、このプロファイルを引き継がせる。

### REQ-490: プロファイルを読み込んだ起動の結果

- kind: ubiquitous
- source: docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A1, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A11, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A15
- verification: review
- how_to_verify: CIの "userns-restriction" ジョブが、Ubuntu 24.04で "kernel.apparmor_restrict_unprivileged_userns" を1にしたまま、リポジトリのプロファイルの対象パスをビルドしたkakoiの場所に書き換えて読み込み、次を観測していることを確かめる。隔離の中の "bwrap" の起動は、2つの状態で同じコマンド "bwrap --unshare-all --ro-bind / / --proc /proc --dev /dev /bin/true" を使う。Ubuntuのbwrap用プロファイルとfiltered用を読み込んだ状態で、hostの起動が0で終わり、filteredの起動が許可した宛先に届いて0で終わり、隔離の中の "bwrap" が0以外で終わる。Ubuntuのbwrap用プロファイルとネスト用を読み込んだ状態で、hostの起動とfilteredの起動が0で終わり、隔離の中の "bwrap" が0で終わる。kakoiのプロファイルを読み込まない状態のfilteredについて、ジョブが既に行っている確認（125で終わること、診断の文言、コマンドが実行されていないこと）が残っていることを確かめる。

制限が有効なUbuntu 24.04で、Ubuntuのbwrap用プロファイルとfiltered用を読み込むと、対象パスのkakoiのhostとfilteredの起動が通り、隔離の中の "bwrap" は通らない。Ubuntuのbwrap用プロファイルとネスト用を読み込むと、hostとfilteredの起動に加えて、隔離の中の "bwrap" が通る。kakoiのプロファイルを読み込まない状態のfilteredは、これまでどおり125で終わる。

### REQ-491: 導入の案内

- kind: ubiquitous
- source: docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A11, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A14, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A16, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A17, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A18, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A19, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A20
- verification: review
- how_to_verify: "docs/getting-started.md" のuser名前空間の節を読み、英語で次の項目をすべて載せていることを確かめる。(1) 2つのプロファイルの違い: filtered用では隔離の中のコマンドにUbuntuの制限が効き、ネスト用ではkakoi経由で起動したコマンドがuser名前空間の中のケーパビリティを得られること。(2) 選び方: 隔離の中でuser名前空間を作るコマンドを使うときだけネスト用を選ぶこと。(3) filtered用はUbuntuのbwrap用プロファイルと合わせて使うことと、それが読み込まれていない環境で読み込むコマンド。このコマンドは(4)の手順より前に置く。(4) 片方のファイルを取得し、対象パスの1行を自分のkakoiの場所に書き換え、"/etc/apparmor.d/kakoi" に入れて "apparmor_parser -r" で読み込む手順。(5) miseで入れた場合の対象パス "@{HOME}/.local/share/mise/installs/github-ba0918-kakoi/*/kakoi" と、"/usr/local/bin/kakoi" に置いた場合は書き換えないこと。(6) どちらのプロファイルも、kakoiを使うホスト側の同じ利用者のプログラムがuser名前空間の許可を得ることを防がないことと、その理由としてホストが信頼する側であること。(7) "apparmor_parser -R" とファイルの削除による取り外し。(8) sysctlで制限を外す方法。(9) 名前空間を作れないときにkakoiが出す診断の引用。公開前に、Ubuntu 24.04以降の環境で、miseで入れたkakoiに対して(3)(4)(5)の手順を書かれたとおりに実行してfiltered用を入れ、filteredの起動が通ることと、隔離の中の "unshare -Ur" が失敗することを観測し、続けて(7)を実行して、filteredの起動が125で終わる状態に戻ることを観測する。"README.md" と "docs/pasta.md" を読み、filteredを使うための方法としてsysctlで制限を外すことだけを挙げた箇所が無く、プロファイルの導入を案内するか、この節を参照していることを確かめる。

"docs/getting-started.md" のuser名前空間の節に英語で、2つのプロファイルの違いと選び方、Ubuntuのbwrap用プロファイルを読み込む手順、対象パスを自分のkakoiの場所に書き換えて導入する手順、取り外しの手順、プロファイルが防がない範囲、sysctlで制限を外す方法を載せる。プロファイルが防がない範囲は、"docs/security.md" の信頼境界（ホストは信頼する側）を理由として書く。"README.md" と "docs/pasta.md" は、filteredを使うための方法としてプロファイルの導入を案内するか、この節を参照する。

### REQ-492: 提供しないもの

- kind: prohibition
- source: docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A3, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A7, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A13, docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A16
- verification: review
- how_to_verify: リポジトリにpasta用のAppArmorプロファイルが無いことを確かめる。この要件を実装する変更の差分を読み、REQ-250の呼び出しの形とREQ-387の配布物の契約を変えていないこと、kakoiの実装にAppArmorのプロファイルを書き出す処理と読み込む処理を足していないこと、名前空間を作れないときの診断の文言を変えていないこと、"docs/security.md" の表 TBL-160 の行を足しても書き換えてもいないことを確かめる。

kakoiはAppArmorプロファイルを出力せず、導入もしない。pasta用のAppArmorプロファイルを提供せず、リリースの書庫にAppArmorプロファイルを入れない。AppArmorプロファイルの提供にともなってkakoiの診断と、既知の隙間の表 TBL-160 を変えない。

## Examples

```gherkin
@id=EX-967 @about=REQ-487 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A6,docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A10,docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A19
Scenario: 2つのプロファイルがリポジトリにある
  Given リポジトリを取得する
  When "apparmor/kakoi" と "apparmor/kakoi-nested" を読む
  Then どちらもプロファイル名が "kakoi" で対象パスが "/usr/local/bin/kakoi" である

@id=EX-968 @about=REQ-487 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A10
Scenario: 2つのプロファイルが同時に当たることは契約違反である
  Given 片方のプロファイルを読み込んである
  When もう片方を読み込む
  Then 前のプロファイルが置き換わらず、同じパスに2つのプロファイルが同時に当たる状態になることは契約違反である

@id=EX-969 @about=REQ-488 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A11
Scenario: filtered用では隔離の中のコマンドが権限を得られない
  Given 制限が有効で、Ubuntuのbwrap用プロファイルとfiltered用を読み込んであり、kakoiは "/usr/bin/bwrap" を使う
  When 隔離の中で "unshare -Ur" を実行する
  Then "unshare" は失敗する

@id=EX-970 @about=REQ-488 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A18
Scenario: filtered用で隔離の中のコマンドが権限を得ることは契約違反である
  Given 制限が有効で、Ubuntuのbwrap用プロファイルとfiltered用を読み込んであり、kakoiは "/usr/bin/bwrap" を使う
  When 隔離の中のコマンドがuser名前空間を作る
  Then その中のケーパビリティを得られることは契約違反である

@id=EX-971 @about=REQ-489 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A12
Scenario: ネスト用ではプログラム自身のプロファイルが残る
  Given 制限が有効で、Ubuntuのbwrap用プロファイルとネスト用を読み込んである
  When 隔離の中で、自分のプロファイルを持つプログラムを起動する
  Then そのプログラムのラベルは、そのプログラムのプロファイルの名前を含む

@id=EX-972 @about=REQ-489 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A12
Scenario: ネスト用が起動したもの全部に同じプロファイルだけを引き継がせることは契約違反である
  Given 制限が有効で、Ubuntuのbwrap用プロファイルとネスト用を読み込んである
  When 隔離の中で、自分のプロファイルを持つプログラムを起動する
  Then そのプログラムが自分のプロファイルを失うことは契約違反である

@id=EX-973 @about=REQ-490 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A11,docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A15
Scenario: filtered用でfilteredが通る
  Given 制限が有効で、Ubuntuのbwrap用プロファイルとfiltered用を読み込んである
  When 対象パスのkakoiをfilteredで起動する
  Then コマンドは許可した宛先に届き、0で終わる

@id=EX-974 @about=REQ-490 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A1,docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A15
Scenario: ネスト用で隔離の中のbwrapが通る
  Given 制限が有効で、Ubuntuのbwrap用プロファイルとネスト用を読み込んである
  When 隔離の中で "bwrap" を起動する
  Then 内側の "bwrap" は0で終わる

@id=EX-975 @about=REQ-490 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A15
Scenario: プロファイルを読み込まないfilteredが通ることは契約違反である
  Given 制限が有効で、kakoiのプロファイルを読み込んでいない
  When filteredで起動する
  Then 125以外で終わることは契約違反である

@id=EX-976 @about=REQ-491 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A19,docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A20
Scenario: 導入の手順を文書から実行できる
  Given miseでkakoiを入れた利用者が "docs/getting-started.md" のuser名前空間の節を読む
  When 書かれた手順でUbuntuのbwrap用プロファイルを読み込み、対象パスを書き換えてfiltered用を入れる
  Then "kakoi" のfilteredの起動が通り、隔離の中の "unshare -Ur" は失敗する

@id=EX-977 @about=REQ-491 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A18
Scenario: プロファイルが防がない範囲を書かないことは契約違反である
  Given 利用者が導入の手順を読む
  When プロファイルが何を防ぐかを探す
  Then kakoiを使うホスト側の同じ利用者のプログラムを防がないことが書かれていないことは契約違反である

@id=EX-978 @about=REQ-492 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A3
Scenario: kakoiはAppArmorプロファイルを出力しない
  Given kakoiの呼び出しの形を確認する
  When REQ-250の5つの形と突き合わせる
  Then AppArmorプロファイルを出力する形は無い

@id=EX-979 @about=REQ-492 @source=docs/decision/brainstorm/2027-01-02-apparmor-profile.md#A7
Scenario: pasta用のプロファイルを提供することは契約違反である
  Given リポジトリの "apparmor/" を確認する
  When 置かれたファイルを列挙する
  Then pastaを対象にするプロファイルがあることは契約違反である
```
