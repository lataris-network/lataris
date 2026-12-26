# Translating Lataris

Lataris speaks thirteen languages: English (the source), Spanish (Latin American), Brazilian Portuguese, French, German, Simplified Chinese, Japanese, Italian, Turkish, Korean, Russian, Arabic (right to left) and Albanian. English strings freeze before translation; a string changed afterwards is translated in the same merge, so all thirteen always ship together.

## The groundwork (`@ltr/ui-kit`, `apps/ui-kit/src/i18n`)

Import from `@ltr/ui-kit` (or `@ltr/ui-kit/i18n`'s source files).

| Piece | What it does |
|---|---|
| `LOCALES`, `LOCALE_INFO` | The thirteen codes with endonym, `dir`, decimal mark and script font. |
| `detectLocale({stored, languages, country})` | Stored choice, then a browser language that is not English (even second in the list), then the region hint, then English. |
| `suggestedLocale({current, stored, languages, country})` | The language to *offer*: only with no stored choice, only when the signals point elsewhere, never for RS, ME, MK (a network's country never chooses a language there). |
| `fetchRegionHint()` | Asks `/api/region` (`{"country":"KW"}`), only when `needsRegionHint(languages)` (the browser named nothing but English). Any failure is no hint. |
| `LanguageOfferBar` | One line in the offered language (its `lang`, `dir`, script font), its own name as a button, and x. Either answer remembers the choice, so the offer never returns. Links are never rewritten. For the website and the web wallet; the apps follow the browser and have a menu. |
| `LanguageMenu`, `LocaleProvider`, `useLocale` | A native select by endonym; keeps `<html lang dir>` in step and remembers the choice. |
| `formatCoinsL`, `formatAmountL`, `formatNumberL`, `formatCountL`, `formatDateL`, `formatRelativeL`, `formatUnitL` | `Intl`-based. Amounts keep the design's gap between groups of three digits in every language and take only the decimal mark from the language; digits are always Latin. |
| `parseAmount(text, locale)` | The safe parser (below). |
| `Ltr` | `<bdi dir="ltr">` for addresses, hashes, links and amounts inside Arabic text. The kit's CSS also isolates `.num` and `code`. |
| `createTranslator(catalogues, locale)` | `t(key, vars)`: `{placeholders}` as in the wallet's `t.ts`, plus plurals `key.one` / `key.few` / `key.other` chosen with `Intl.PluralRules` from `vars.count`. A key without variants works as before, so the wallet and desktop catalogues can migrate unchanged. |
| `checkCatalogues(catalogues)` | The completeness test (below). |
| `GLOSSARY` | The terms below, in every language. |

### Amounts: the safe parser

`1,5` is never read as 15, and `1.500` is never guessed. `parseAmount` returns `{ok, units, canonical}` or an error code (`empty`, `invalid`, `ambiguous`, `too_many_decimals`, `too_large`), each with a sentence in all thirteen languages (`amountErrorText`):

- the language's own decimal mark is the decimal point; the other mark with one or two digits after it (`1,5` in English, `1.5` in German) is refused as ambiguous;
- one mark before exactly three digits after a one-to-three digit non-zero whole part (`1.500`, `12,345`) can be read two ways in any language, so it is refused;
- spaces, no-break and thin spaces and the apostrophe between digits group; a repeated mark groups and must be in threes; two kinds of mark are read by position (`1.234,56`);
- digits of any script (Arabic-Indic, Persian, full-width) are read; no sign, exponent, letters, or more than eight decimals.

The till's keypad accepts the language's decimal mark only as a key (English: `.`; German: `,`; the numpad decimal key always), and a pasted amount goes through `parseAmount`. CSV and the services keep `.` as the decimal point and ISO dates.

## Rules

1. **Brand and product names stay exactly as written, in every language and script:** Lataris, LTR, RandomX and the coin and network names of the swaps (Bitcoin, Ethereum, Ether, USDC, USDT) are never translated, transliterated, declined or given an ending. Rephrase the sentence instead (Turkish "Lataris cuzdani", never a suffix on the name; Russian "адрес Bitcoin", "монеты Bitcoin", never "Биткоина"; Korean "Bitcoin 주소"; Japanese "Bitcoin アドレス"; Chinese "Bitcoin 地址"). In Chinese, Japanese and Korean the name is set apart by a space from the words next to it, and in Arabic the conjunction و is not joined to a Latin name ("ETH و USDC"). `BRAND_NAMES` (`apps/ui-kit/src/i18n/locales.ts`) lists the names; `checkCatalogues` fails a text that loses a name the English text has, joins it to a word, or adds an ending or apostrophe suffix (Turkish "Bitcoin'i"), and `BRAND_LOCAL_FORMS` fails a transliteration in the language's own script (比特币, ビットコイン, 비트코인, Биткоин, بيتكوين and the like) even beside the Latin name.
2. **Recovery words stay in the English word list.** The words themselves are never translated or transliterated; only the screens around them are.
3. **Forms, questionnaires, legal and clinical documents are translated literally**: same questions, same order, same meaning, no paraphrase. Wallet and till screens follow the same discipline: a sentence about money says the same thing as the English one.
4. **Use the glossary.** The same word for the same thing, in the way each language's mainstream wallets say it. No other cryptocurrency is named in the glossary.
5. **Never "final".** A confirmation makes a payment harder to reverse; no language may call it final or irreversible.
6. **Right to left (Arabic):** `<html dir="rtl">` comes from the locale; layout uses logical properties; an amount, address, hash or link is wrapped in `<Ltr>` (or is `.num` / `code`, which the kit isolates); the key tag mirrors.
7. **Numbers:** Latin digits everywhere in amounts; the language's decimal mark; groups of three separated by a no-break gap, never a comma or dot; dates in UTC.
8. **Plurals** use the categories of the language (`Intl.PluralRules`), and the completeness test requires every category the rules can return: Japanese, Chinese and Korean `other`; English, German, Turkish and Albanian `one`, `other`; Russian `one`, `few`, `many`, `other`; Arabic all six; Spanish, French, Italian and Portuguese `one`, `many`, `other`, where `many` is the form for millions ("1 000 000 de bloques"). Where a sentence has a noun or verb that must agree with a number, the number is the `{count}` of that sentence's own key; the code never picks a noun with `=== 1`.
9. **Technical identifiers** (`regtest`, HTTP codes, `{detail}` from a service) stay as written; the sentence around them is translated.
10. **Services' English errors map to catalogue codes.** `ltr-walletd` and the browser wallet core name a failure by `error.data.reason` (docs/RPC.md, "Error reasons"); each reason has a sentence `err.<reason>` in every catalogue of the web wallet (`apps/wallet-web/src/errorreason.ts`) and the English message is shown only for a failure with no reason or a reason the wallet does not know. A sentence that must carry the node's, a maker's or a source's own words ends with `{detail}`, which stays as written (rule 9). The point of sale maps its service's errors the same way (apps/pos/src/api.ts).
11. The iOS install hint uses the words iOS itself uses (Share, Add to Home Screen) and writes iPhone and iPad as they are.

## Workflow

1. **Sonnet (medium effort) translates.** Add English keys to the app catalogue (`en.ts`), translate into the twelve other files against the glossary and these rules. Keep every key and every `{placeholder}`.
2. **Haiku checks the mechanics:** run the completeness test (`checkCatalogues`: every key in every language, the same placeholders, no empty text, brand names untouched, no English left behind, plural categories present). It fails the build.
3. **Codex checks the safety-critical strings** (recovery words, password, send/confirm amounts, fees, warnings, the sentences that tell a cashier what has and has not been paid): for each language, the strings and translations go to `codex exec --skip-git-repo-check` with a request for a back-translation and any change of meaning. FIX lines are applied, and the result is recorded below. Native-speaker review is still recommended before a language is announced.
4. Everything for one change merges together, in all thirteen languages.

## Glossary

Source of truth: `apps/ui-kit/src/i18n/glossary.ts`. Spanish is Latin American, Portuguese Brazilian.

| Term | en | es | pt-BR | fr | de | zh-CN | ja | it | tr | ko | ru | ar | sq |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| wallet | wallet | billetera | carteira | portefeuille | Wallet | 钱包 | ウォレット | portafoglio | cüzdan | 지갑 | кошелёк | المحفظة | portofoli |
| recovery_words | recovery words | palabras de recuperación | palavras de recuperação | mots de récupération | Wiederherstellungswörter | 恢复助记词 | リカバリーワード | parole di recupero | kurtarma kelimeleri | 복구 단어 | слова восстановления | كلمات الاستعادة | fjalët e rikuperimit |
| password | password | contraseña | senha | mot de passe | Passwort | 密码 | パスワード | password | parola | 비밀번호 | пароль | كلمة المرور | fjalëkalim |
| send | send | enviar | enviar | envoyer | senden | 发送 | 送金 | invia | gönder | 보내기 | отправить | إرسال | dërgo |
| receive | receive | recibir | receber | recevoir | empfangen | 接收 | 受け取り | ricevi | al | 받기 | получить | استلام | merr |
| amount | amount | monto | valor | montant | Betrag | 金额 | 金額 | importo | tutar | 금액 | сумма | المبلغ | shuma |
| fee | fee | comisión | taxa | frais | Gebühr | 手续费 | 手数料 | commissione | ücret | 수수료 | комиссия | الرسوم | tarifë |
| confirmation | confirmation | confirmación | confirmação | confirmation | Bestätigung | 确认 | 承認 | conferma | onay | 확인 | подтверждение | تأكيد | konfirmim |
| pending | pending | pendiente | pendente | en attente | ausstehend | 待处理 | 保留中 | in sospeso | beklemede | 대기 중 | в ожидании | قيد الانتظار | në pritje |
| address | address | dirección | endereço | adresse | Adresse | 地址 | アドレス | indirizzo | adres | 주소 | адрес | العنوان | adresë |
| address_book | address book | libreta de direcciones | agenda de endereços | carnet d’adresses | Adressbuch | 地址簿 | アドレス帳 | rubrica | adres defteri | 주소록 | адресная книга | دفتر العناوين | libri i adresave |
| balance | balance | saldo | saldo | solde | Guthaben | 余额 | 残高 | saldo | bakiye | 잔액 | баланс | الرصيد | bilanci |
| testnet | testnet | red de prueba | rede de teste | réseau de test | Testnetz | 测试网 | テストネット | rete di test | test ağı | 테스트넷 | тестовая сеть | الشبكة التجريبية | rrjeti provë |
| faucet | faucet | faucet | faucet | faucet | Faucet | 水龙头 | フォーセット | faucet | faucet | 파우셋 | кран тестовых монет | صنبور العملات التجريبية | faucet |
| test_coins | test coins | monedas de prueba | moedas de teste | pièces de test | Testmünzen | 测试币 | テストコイン | monete di prova | test coinleri | 테스트 코인 | тестовые монеты | عملات تجريبية | monedha provë |
| mining | mining | minería | mineração | minage | Mining | 挖矿 | マイニング | mining | madencilik | 채굴 | майнинг | التعدين | minimi |
| node | node | nodo | nó | nœud | Node | 节点 | ノード | nodo | düğüm | 노드 | узел | العقدة | nyje |
| peer | peer | par | par | pair | Peer | 对等节点 | ピア | peer | eş | 피어 | пир | نظير | peer |
| block | block | bloque | bloco | bloc | Block | 区块 | ブロック | blocco | blok | 블록 | блок | الكتلة | bllok |
| transaction | transaction | transacción | transação | transaction | Transaktion | 交易 | トランザクション | transazione | işlem | 거래 | транзакция | معاملة | transaksion |
| swap | swap | intercambio | troca | échange | Tausch | 兑换 | スワップ | scambio | takas | 스왑 | обмен | مبادلة | këmbim |
| quote | quote | cotización | cotação | cotation | Kursangebot | 报价 | 見積もり | quotazione | teklif | 견적 | котировка | عرض السعر | kuotë |
| rate | rate | tipo de cambio | taxa de câmbio | taux de change | Wechselkurs | 汇率 | レート | tasso di cambio | kur | 환율 | курс | سعر الصرف | kursi |
| refund | refund | reembolso | reembolso | remboursement | Rückerstattung | 退款 | 払い戻し | rimborso | iade | 환불 | возврат | استرداد المبلغ | rimbursim |
| unlock | unlock | desbloquear | desbloquear | déverrouiller | entsperren | 解锁 | ロック解除 | sblocca | kilidi aç | 잠금 해제 | разблокировать | فتح القفل | zhkyç |
| lock | lock | bloquear | bloquear | verrouiller | sperren | 锁定 | ロック | blocca | kilitle | 잠그기 | заблокировать | قفل | kyç |
| backup | backup | copia de seguridad | backup | sauvegarde | Backup | 备份 | バックアップ | backup | yedek | 백업 | резервная копия | نسخة احتياطية | kopje rezervë |
| restore | restore | restaurar | restaurar | restaurer | wiederherstellen | 恢复 | 復元 | ripristina | geri yükle | 복원 | восстановить | استعادة | rikthe |
| invoice | invoice | factura | fatura | facture | Rechnung | 发票 | 請求書 | fattura | fatura | 청구서 | счёт | فاتورة | faturë |
| point_of_sale | point of sale | punto de venta | ponto de venda | point de vente | Kasse | 销售点 | POS | punto vendita | satış noktası | POS | касса | نقطة البيع | pika e shitjes |
| payment_request | payment request | solicitud de pago | solicitação de pagamento | demande de paiement | Zahlungsanforderung | 付款请求 | 支払いリクエスト | richiesta di pagamento | ödeme talebi | 결제 요청 | запрос на оплату | طلب دفع | kërkesë pagese |
| qr_code | QR code | código QR | código QR | code QR | QR-Code | 二维码 | QRコード | codice QR | QR kodu | QR 코드 | QR-код | رمز QR | kod QR |
| copy | copy | copiar | copiar | copier | kopieren | 复制 | コピー | copia | kopyala | 복사 | копировать | نسخ | kopjo |
| paste | paste | pegar | colar | coller | einfügen | 粘贴 | 貼り付け | incolla | yapıştır | 붙여넣기 | вставить | لصق | ngjit |
| scan | scan | escanear | escanear | scanner | scannen | 扫描 | スキャン | scansiona | tara | 스캔 | сканировать | مسح | skano |
| cancel | cancel | cancelar | cancelar | annuler | abbrechen | 取消 | キャンセル | annulla | iptal | 취소 | отмена | إلغاء | anulo |
| confirm | confirm | confirmar | confirmar | confirmer | bestätigen | 确认 | 確認 | conferma | onayla | 확인 | подтвердить | تأكيد | konfirmo |
| continue | continue | continuar | continuar | continuer | weiter | 继续 | 続ける | continua | devam | 계속 | продолжить | متابعة | vazhdo |
| back | back | atrás | voltar | retour | zurück | 返回 | 戻る | indietro | geri | 뒤로 | назад | رجوع | prapa |
| settings | settings | configuración | configurações | paramètres | Einstellungen | 设置 | 設定 | impostazioni | ayarlar | 설정 | настройки | الإعدادات | cilësimet |
| language | language | idioma | idioma | langue | Sprache | 语言 | 言語 | lingua | dil | 언어 | язык | اللغة | gjuha |
| history | history | historial | histórico | historique | Verlauf | 历史记录 | 履歴 | cronologia | geçmiş | 내역 | история | السجل | historiku |
| status | status | estado | status | statut | Status | 状态 | ステータス | stato | durum | 상태 | статус | الحالة | statusi |
| expired | expired | vencido | expirado | expiré | abgelaufen | 已过期 | 期限切れ | scaduto | süresi doldu | 만료됨 | истёк | منتهي الصلاحية | skaduar |
| paid | paid | pagado | pago | payé | bezahlt | 已支付 | 支払い済み | pagato | ödendi | 결제 완료 | оплачено | مدفوع | paguar |
| unpaid | unpaid | sin pagar | não pago | impayé | unbezahlt | 未支付 | 未払い | non pagato | ödenmedi | 미결제 | не оплачено | غير مدفوع | pa paguar |
| underpaid | underpaid | pago insuficiente | pagamento a menos | paiement insuffisant | zu wenig bezahlt | 少付 | 支払い不足 | pagamento insufficiente | eksik ödendi | 부족 결제 | оплачено не полностью | مدفوع بأقل من المطلوب | paguar më pak |
| overpaid | overpaid | pago de más | pagamento a mais | paiement excédentaire | zu viel bezahlt | 多付 | 支払い超過 | pagamento in eccesso | fazla ödendi | 초과 결제 | оплачено с избытком | مدفوع بأكثر من المطلوب | paguar më shumë |
| receipt | receipt | recibo | recibo | reçu | Beleg | 收据 | レシート | ricevuta | makbuz | 영수증 | чек | إيصال | dëftesë |
| note | note | nota | nota | note | Notiz | 备注 | メモ | nota | not | 메모 | примечание | ملاحظة | shënim |
| total | total | total | total | total | Gesamt | 总计 | 合計 | totale | toplam | 합계 | итого | الإجمالي | totali |
| network | network | red | rede | réseau | Netzwerk | 网络 | ネットワーク | rete | ağ | 네트워크 | сеть | الشبكة | rrjeti |
| syncing | syncing | sincronizando | sincronizando | synchronisation en cours | wird synchronisiert | 同步中 | 同期中 | sincronizzazione in corso | senkronize ediliyor | 동기화 중 | синхронизация | جارٍ المزامنة | po sinkronizohet |
| offline | offline | sin conexión | offline | hors ligne | offline | 离线 | オフライン | offline | çevrimdışı | 오프라인 | офлайн | غير متصل | jashtë linje |
| connection | connection | conexión | conexão | connexion | Verbindung | 连接 | 接続 | connessione | bağlantı | 연결 | соединение | الاتصال | lidhja |
| sign_in | sign in | iniciar sesión | entrar | se connecter | anmelden | 登录 | ログイン | accedi | giriş yap | 로그인 | войти | تسجيل الدخول | hyr |
| access_token | access token | token de acceso | token de acesso | jeton d’accès | Zugriffstoken | 访问令牌 | アクセストークン | token di accesso | erişim belirteci | 액세스 토큰 | токен доступа | رمز الوصول | token qasjeje |
| warning | warning | advertencia | aviso | avertissement | Warnung | 警告 | 警告 | avviso | uyarı | 경고 | предупреждение | تحذير | paralajmërim |
| error | error | error | erro | erreur | Fehler | 错误 | エラー | errore | hata | 오류 | ошибка | خطأ | gabim |
| try_again | try again | intentar de nuevo | tentar novamente | réessayer | erneut versuchen | 重试 | 再試行 | riprova | tekrar dene | 다시 시도 | повторить | إعادة المحاولة | provo përsëri |
| change | change | cambio | troco | monnaie rendue | Wechselgeld | 找零 | おつり | resto | para üstü | 잔돈 | сдача | الباقي | kusuri |
| coin | coin | moneda | moeda | pièce | Münze | 币 | コイン | moneta | coin | 코인 | монета | عملة | monedhë |
| block_explorer | block explorer | explorador de bloques | explorador de blocos | explorateur de blocs | Block-Explorer | 区块浏览器 | ブロックエクスプローラー | block explorer | blok gezgini | 블록 탐색기 | обозреватель блоков | مستكشف الكتل | eksploruesi i blloqeve |
| transaction_id | transaction ID | ID de transacción | ID da transação | ID de transaction | Transaktions-ID | 交易 ID | トランザクションID | ID transazione | işlem kimliği | 거래 ID | ID транзакции | معرّف المعاملة | ID e transaksionit |
| security | security | seguridad | segurança | sécurité | Sicherheit | 安全 | セキュリティ | sicurezza | güvenlik | 보안 | безопасность | الأمان | siguria |
| unconfirmed | unconfirmed | sin confirmar | não confirmado | non confirmé | unbestätigt | 未确认 | 未承認 | non confermato | onaylanmamış | 미확인 | не подтверждено | غير مؤكد | i pakonfirmuar |

## Check record

Checked 2026-12-11 with the Codex CLI (`codex exec --skip-git-repo-check`, the owner's subscription), independent of the translator. Each language was sent the safety-critical strings of the point of sale and the kit (status words, every cashier sentence about amounts paid, short, over or unconfirmed, the confirmation meter and its caveat, the sentences that say a code is hidden, charge and "ask for the rest", the "cannot spend" footer, the amount parser's refusals) plus 24 glossary terms (recovery words, password, fee, send, confirmation, refund, unlock, lock, backup, restore, warning ...), asking for a back-translation and any change of meaning. Pass 1 checked every item; strings it flagged were rewritten and only those were sent again (pass 2).

| Language | Items checked | Flagged in pass 1 | Rewritten | Pass 2 |
|---|---|---|---|---|
| es | 89 | 7 | 6 | only qr.hidden_lost (see below) |\n| pt-BR | 89 | 4 | 4 | 0 flagged |\n| fr | 89 | 4 | 4 | 0 flagged |\n| de | 89 | 3 | 3 | 0 flagged |\n| zh-CN | 88 | 5 | 5 | 0 flagged |\n| ja | 88 | 2 | 2 | only qr.hidden_lost (see below) |\n| it | 89 | 3 | 3 | only qr.hidden_lost (see below) |\n| tr | 89 | 3 | 3 | 0 flagged |\n| ko | 88 | 11 | 4 | 0 flagged |\n| ru | 89 | 10 | 10 | only meter.togo (see below) |\n| ar | 89 | 4 | 3 | only qr.hidden_lost (see below) |\n| sq | 89 | 6 | 6 | only qr.hidden_lost (see below) |\n
Notes:

- **Declined flags** (meaning already right): Korean "seen" as 감지 (the English source says "seen", not "confirmed"); Spanish keypad "separador decimal" (the mark differs by locale); Russian and Arabic `confirmations.other` (only reached by fractions, never by a count); Korean glossary "change" kept as 잔돈; Korean overpaid "청구된".
- **`qr.hidden_lost`**: the English source says "payments to it", which does not say whether "it" is the till, the code or the request. All twelve translations say "payments to this payment request", which is what is meant; pass 2 asked for the literal "to the code" in some languages. Kept, and the English source should say "payments to this payment request" the next time it is edited.
- **Russian `meter.togo`** reads "{confirmations}, {about}" after "осталось:" ("remaining:"), so "more" is carried by that word.
- Items this pass could not settle, for the native-speaker review the plan recommends: Albanian "clipboard" (kept as the English loan word), Japanese and Korean "POS" as the app's word for point of sale, Albanian "kuotim" and "gjendja e portofolit", Korean "잔돈".
- Product name "Point of Sale" is translated as a descriptor next to the untouched name Lataris (for example "Lataris Kasse", "Lataris 销售点"). If the owner treats "Point of Sale" as a product name, `shell.app` and `shell.title` are the only strings to change.

### Errors in the reader's language and plural forms (2026-12-12)
**What changed.** The web wallet shows the failures of `ltr-walletd`, the browser core and the swap service from a
catalogue sentence chosen by a stable reason (docs/RPC.md, "Error reasons"; `apps/wallet-web/src/errorreason.ts`): 71
sentences `err.<reason>` in each of the twelve languages (wrong password and locked wallet, too many tries, insufficient
funds with the amounts, fee too high or too low, wrong or foreign-network addresses, amounts below the dust limit, node
unreachable, rate limits, the browser wallet's "not available here", and every swap refusal the Swap screen can show,
including a maker's reasons for giving no quote). The English message is kept only for a reason the wallet does not know.
Counted texts of the wallet now have one key per plural category of the language (`Intl.PluralRules`): 53 counted texts
and 4 reworded plain ones (`settings.imported`, `vaultrestore.asked_about_n_addresses_found_m`, `tx.height_confirmations`,
`confirm.count_more_about`) in the web wallet, six more in the desktop app and the explorer (`range.blocks`,
`range.or_more_blocks`, `supply.summary`, `mining.reorgs_text`, the prune keep count, the peer limit), and the form for
millions (`many`) of every existing counted text of the explorer, faucet, desktop, point of sale and website in Spanish,
French, Italian and Portuguese. Sentences whose nouns and verbs agreed with a number through `=== 1` in the code
(savings plans, health findings, reorganisation notices, import results, the confirmation meter) are now one key per
category, so Russian (`one`/`few`/`many`/`other`), Arabic (all six) and the languages with one form read right. The
swap screens' counted texts were converted the same way afterwards (see "Swap screen plurals" below). The texts of the website that count a constant fixed at build time
(`{years}`, `{hours}`, `{blocks}`, `{days}`) are written for that value.

**How.** Drafts: the Codex CLI on `gpt-6-luna` (twelve languages, chunks of about fourteen keys, the glossary, the wallet's
own words for nearby texts, the categories of the language with example numbers). Mechanical check on every draft (keys,
placeholders, the categories the language needs) before it was kept. Safety check: a separate fresh `gpt-6-luna` call per
language, over every error sentence and every counted text of the wallet (all categories, with example numbers), asking
for a back-translation and any change of meaning, a wrong noun number or case for the stated numbers, and anything that
could mislead about money or safety; FIX lines were applied after the placeholders were checked again. A register pass
(a fresh call per language) found the German and Albanian drafts in the informal register (the wallet uses Sie and ju) and
five Spanish and Turkish forms; all were rewritten. Two English forms the first test run exposed were restored
("about a minute", "worth less than moving it would cost").

| Language | Items checked | Flagged, pass 1 | Applied | Flagged, pass 2 | Applied | Register fixes |
|---|---|---|---|---|---|---|
| es | 242 | 56 | 4 | 52 | 0 | 5 |
| pt-BR | 242 | 58 | 5 | 52 | 1 | 0 |
| fr | 242 | 54 | 8 | 49 | 2 | 0 |
| de | 186 | 4 | 4 | 8 | 8 | 33 |
| zh-CN | 130 | 1 | 1 | 1 | 1 | 0 |
| ja | 130 | 3 | 3 | 0 | 0 | 0 |
| it | 242 | 59 | 8 | 52 | 1 | 0 |
| tr | 186 | 1 | 1 | 0 | 0 | 2 |
| ko | 130 | 3 | 3 | 1 | 1 | 0 |
| ru | 298 | 13 | 13 | 12 | 12 | 0 |
| ar | 410 | 10 | 10 | 11 | 11 | 0 |
| sq | 186 | 2 | 2 | 1 | 1 | 32 |

Notes:

- **Declined flags: the millions form in Spanish, French, Italian and Portuguese.** The reviewer asked to drop "de"/"di" from the
  `many` forms ("1 000 000 de bloques", "1 000 000 de blocs", "1 000 000 di blocchi", "1 000 000 de blocos"); the
  `many` category is the form for millions and those languages write it with the preposition. Flags declined: es 52, pt-BR 53,
  fr 46, it 51 in pass 1, and as many in pass 2 (the reviewer repeats them). Every other flag was applied except where it
  would have changed a placeholder.
- Pass 2 flagged fewer in the languages that were fixed in pass 1 (Japanese, Turkish, Korean, Albanian: none or one); the
  Russian, Arabic and German flags of pass 2 were applied and are mostly agreement of a noun with an example number
  (Russian `few`, Arabic `two` and `few`). Arabic forms for 0 and for 3 to 10 may share a word; the test only requires that
  every category has a text.
- The explorer, desktop, point-of-sale, faucet and website forms for millions (`many`) were drafted in Spanish, French,
  Italian and Portuguese (64 texts each) and the six converted explorer and desktop texts in all twelve languages; the converted
  texts were checked in a separate call (es 11 flagged, pt-BR 16, fr 5, it 5, de 3, ru 3, sq 3, ar 2, zh-CN 1, ko 1, ja 0, tr 0;
  all applied but the `many` ones). The millions forms were not back-checked: they are mechanical extensions of the existing texts.
- For the native-speaker review the plan recommends: the Arabic plural forms of `savings.*` and `health.*` sentences,
  Albanian and Turkish forms of the swap refusal sentences, Japanese "ロック解除" against the glossary's word in the error
  sentences, and the Russian `other` form (fractions, never reached by a count).

### Swap screen plurals (2026-12-12)
The counted `swap.*` texts are now one key per plural category in all thirteen catalogues: the confirmations of a lock
(`swap.once_your_lock_has_n_confirmations`, `swap.by_itself_once_makers_lock_has_n_confirmations`,
`swap.n_of_needed_confirmations_on_chain`), the remaining time (`swap.about_minutes_more`), the swaps found
(`swap.found_swaps`) and the four refund explanations counted in hours (`swap.if_*_never_locks_*`). The confirmation
noun phrase is the wallet's `common.n_confirmations`; `swap.one_confirmation`, `swap.n_confirmations`,
`swap.about_a_minute_more`, `swap.about_n_minutes_more`, `swap.found_one_swap` and `swap.found_n_swaps` are gone. Drafted by
the Codex CLI on `gpt-6-luna` with the wallet's glossary, its register and its old swap words; every draft checked for keys,
placeholders and categories; then one fresh-context `gpt-6-luna` call per language over the 9 texts in every category (back-translation, meaning,
noun number for the example numbers). Flags: es 9, fr 10, pt-BR 10, it 9 (all but one of the French and Portuguese
`one` forms are the millions form `many`, declined as above), ko 1, ru 1, sq 1, ar 6 (applied), de, zh-CN, ja, tr 0;
applied: pt-BR 1, fr 1, ko 1, ru 1, sq 1, ar 6. `catalogue.test.ts` now also runs the kit's `checkCatalogues` on every counted text of the
wallet, so a missing category fails there as well as in the wallet's own test.

## The website (`apps/website`)

English is at `/`, each other language under its code (`/es/why`, `/pt-BR/download`, `/ar`), as one prerendered file per page and language (`vite.config.ts`, `src/seo.ts`): `<html lang dir>`, the page's whole text (`src/prerender.tsx`; the browser takes it over as it stands), its own title and description for search results (`route.<page>.seo.*`), a canonical address, `hreflang` alternates for all thirteen languages and `x-default`, `og:locale`, a 404 per language (`/<lang>/404.html`) and `sitemap.xml`, an index of `sitemap-pages.xml` (every page in every language) and `sitemap-apps.xml` (the pages of the apps on the subdomains). A page's date in it is the day its English text last changed, kept in `src/page-dates.json`: after changing a page's text, run `WRITE_PAGE_DATES=1 pnpm --filter @ltr/website test seo`. The deployed server must answer a missing address under `/<lang>/` with that language's `404.html`.

- **Catalogues:** `src/i18n/en.ts` is the source; `src/i18n/<code>.ts` is one file per language, loaded on demand (the page's own language only). A text may carry inline markup: `**bold**`, `*emphasis*`, `` `code` ``, `[words](target)`; a target is a page (`/why#fees`, the language is added), `doc:<key>` (sources.ts), `url:<name>` (links.ts) or an https address, and is the same in every language (`i18n.test.ts` compares them). Numbers, amounts and dates come from the kit's formatters through `useI18n()`.
- **Language offer:** the kit's rules (stored choice, then the browser's languages, then `/api/region` from the explorer only when the browser named nothing but English; never for RS, ME, MK). One line in the offered language, its own name or ×, never returns after either; no link is rewritten. A visitor who chose another language is taken from an English address to that language's page. The language menu is in the header from 1024 px, in the navigation sheet below it, and in the footer.
- **Tests:** `languages.test.ts` runs the honesty rules on every language's rendered pages (no hedge, no marketing superlative, no other cryptocurrency in the language's own script, "final" only to deny it, pinned sentences on the same pages as in English); `i18n.test.ts` the catalogues and addresses; `e2e/i18n.spec.ts` every page in every language, the offer, the menu, right-to-left, axe.
- **Drafts:** the first half was translated by Claude, the second half (developers, status, FAQ, not-found, offline) drafted by the Codex CLI on `gpt-6-luna` and validated mechanically (keys, placeholders, link targets, code spans, names).

### Check record: the website

Checked 2026-12-11. Each language's safety-critical strings (security, download and verification, wallets: recovery words, passwords, signing and sending, recovery rule, testnet warning, the FAQ's security answers; 154 per language) went to the Codex CLI on `gpt-6-luna` in a fresh call per language, with the English, for a back-translation and any change of meaning. Flagged items were corrected from the reviewer's proposal, except where the English itself was right (the French macOS button "OK").

| Language | Items checked | Flagged |
|---|---|---|
| es | 154 | 1 |
| pt-BR | 154 | 4 |
| fr | 154 | 4 |
| de | 154 | 2 |
| zh-CN | 154 | 1 |
| ja | 154 | 2 |
| it | 154 | 3 |
| tr | 154 | 1 |
| ko | 154 | 3 |
| ru | 154 | 1 |
| ar | 154 | 3 |
| sq | 154 | 2 |

Terms that need native review: Albanian "çip", "kërkesë pagese" and portofol/portofoli; Japanese and Korean UI names of Windows and macOS dialogs and the web wallet's button names ("Move a payment", "Choose coins", "Test a restore") against the wallet's own catalogue; Arabic "نبذة عن هذا الـ Mac"; Turkish phrasing that avoids a suffix on the name (Lataris projesi / uygulaması / ağı); the sentence order of the Russian plural forms of the launch notes.

### Split recovery words and the Network page (2026-12-23)

Three texts of the website: `wallets.backup.sheets` (new), `faq.password.a` (its last sentence) and `mining.odds.p2`
(one sentence added), with the wallet's own words for "sheet" and the explorer's for its Network page. The Codex CLI on
`gpt-6-luna`, a fresh call per language, back-translated all three in the twelve languages: no change of meaning. Two
flags (it, sq) asked for the quoted link name in English and were declined; looking at them showed that four languages
(ar, es, it, sq) did not quote the link as the wallet writes it, which is corrected. `i18n.test.ts` now compares the
quoted names with the wallet's catalogues in all thirteen languages.

### Android on the Download page (2026-12-12)

13 new keys in the website catalogue (`download.android.*`, `download.check.android*`, `download.file.android*`, `download.first.android.*`: the Android door, the link to the x86_64 file, the browser wallet as the other way, the check with `SHA256SUMS.android`, the sideload steps). Drafted in twelve languages by the Codex CLI on `gpt-6-luna` (`codex exec -m gpt-6-luna --skip-git-repo-check --ephemeral -s read-only`, one call per language, with 17 existing lines of the same page as the terms and register, and the rules: literal, names unchanged, markup and placeholders kept, the words Android itself shows in that language for the settings). Every draft was checked mechanically for keys, placeholders, `**` and backticks, link targets and the unchanged names (Android, Chromebooks, SHA256SUMS(.android), arm64, x86_64, .apk): no problem. Then a separate fresh-context `gpt-6-luna` call per language gave a back-translation of each of the 13 items and any change of meaning: 5 of 12 languages had one item flagged. Applied: zh-CN `download.first.android.2` (the setting is "允许来自此来源的应用"), fr `download.first.android.intro` (the draft had dropped "once"), ar `download.check.android.note` (the draft read as if the maintainers sign the files; the English says they sign the list). Not applied: ru `download.file.androidX86_64` (the checker's proposal drops "Android" from "Android emulators", which the English says), pt-BR `download.first.android.4` (the English too names the screen "Install unknown apps" there, which is where the switch of step 2 sits). The setting names in the steps are Android's own words in each language as the models gave them: they need a native speaker with a phone in that language before the languages are announced.

### RandomX texts (2026-12-12)

The proof-of-work change (ADR 0022) rewrote 15 website texts and added 10 (mining page, FAQ, home, how it works,
cryptography, developers). Each was drafted in all twelve languages by the Codex CLI on `gpt-6-luna`, checked
mechanically, then reviewed by a separate, fresh-context `gpt-6-luna` run against the glossary and each catalogue's
own terms. Pass 1 flagged 43 of 300 (mostly "free memory" read as disk space, "earlier block" read as "the previous
block", glossary words for node and test coins, the German catalogue's "minen"); the rewrites went through pass 2
(12 flagged, all glossary words) and pass 3 (1 flagged, the Chinese mining verb). Two Turkish sentences that declined
RandomX with an apostrophe were rephrased; `BRAND_NAMES` now holds RandomX, so the completeness check keeps it as
written in every language.

### Main in the apps (2026-12-12)

The desktop app and the browser wallet run main. New texts: seven in the desktop catalogues (main's line on the
first-run screen, its peers and RPC port hints, the Developer note, the no-peers status, the Mining card's title
and hint on main), three in the web wallet's (main's page title, the wrong-file message, an empty history without
test coins) and five website texts that said the desktop app joins the testnet by default. Drafted in all twelve
languages by the Codex CLI on `gpt-6-luna` from the English and each catalogue's own texts for the same places
(its names for Main and Testnet), checked mechanically by the catalogue tests (keys, placeholders, names in Latin
script), then back-translated by a separate, fresh-context `gpt-6-luna` run: 9 of 180 flagged. Applied: "Main's
default" written out as the main network's default port (es, fr, it, pt-BR, sq), a neutral status in Italian, and
memory, not storage, in German (the catalogue's own "davon 3 GB frei"). Kept: the French and Korean mining hints,
which are the catalogues' existing hints without the testnet sentence (the Korean "내 지갑" is this app's wording).

### Main network start (2026-12-12)

Main's launch genesis replaced the "public genesis ceremony" texts: `faq.live.a` and `monetary.premine.p1` now
give main's start time through a `{date}` placeholder (the kit's UTC date formatter, `x.date`). Both were drafted
in all twelve languages by the Codex CLI on `gpt-6-luna` from the English and each catalogue's old text (its terms
and its testnet link words), checked mechanically (placeholder, link target), then back-translated by a separate,
fresh-context `gpt-6-luna` run. The first English wording of the start rule ("accepts a main block more than two
hours before that time") was read as a block's timestamp in German; the English was made unambiguous and all twelve
redrafted. The check flagged one item, the Italian "il {date}"; it stays, since the suggested "alle" needs an hour
and the value starts with the day ("15 dic 2026, 00:00 UTC").

### Explorer and faucet (2026-12-11)

`apps/explorer-web` (568 English keys) and `apps/faucet-web` (120 keys) are translated into the twelve languages (catalogues in each app's `src/i18n`, completeness test `catalogue.test.ts`). The check was run with the Codex CLI on `gpt-6-luna` (`codex exec -m gpt-6-luna --skip-git-repo-check --ephemeral -s read-only`), one fresh call per language and app, independent of the translator. Each call got the safety-critical lines with a request for a literal back-translation and a `FIX key: ...` line for any change of meaning: the faucet's address entry and refusals (74 lines: every `addr.*`, `form.*`, `claim.*`, `refusal.*`, the paid / signed / queued sentences, the network names) and the explorer's lines about payments and confirmations (51 lines: transaction status and spent / unspent, balance and unconfirmed notes, the work behind a confirmation, the supply check's verdict, search misses, errors, the stopped-explorer notice, CSV caps). One pass each.

| Language | Faucet FIX (applied) | Explorer FIX (applied) |
|---|---|---|
| es | 0 | 1 (1) |
| pt-BR | 0 | 0 |
| fr | 0 | 1 (0, wording) |
| de | 0 | 1 (0, wording) |
| zh-CN | 5 (1, the rest wording) | 3 (0, `.one` forms) |
| ja | 1 (1) | 8 (0, wording and `.one` forms) |
| it | 0 | 0 |
| tr | 1 (0, wording) | 3 (0, wording) |
| ko | 1 (1) | 3 (0, `.one` forms) |
| ru | 1 (1) | 7 (3) |
| ar | 1 (0, wording) | 1 (0, wording) |
| sq | 1 (1) | 1 (1) |

Notes:

- The faucet's "challenge" is rendered as a task or request in several languages; the check flagged it in ko, ru and sq and the wording now says it is the proof-of-work request (ru "Проверочное задание", sq "Sfida").
- The explorer's `tx.spent_by` and `tx.spending_by` in Russian name the spending transaction in the instrumental case; Spanish `work.spoken` reads "2 elevado a {power}".
- The faucet's address refusals name the network the address is for and the prefix the right ones start with; the prefix, addresses, hashes and ids are shown left to right, also in Arabic.
- An earlier pass with the CLI's default model was discarded; only the `gpt-6-luna` results are recorded here.
- For the native-speaker review the plan recommends: coinbase, mempool, witness, subsidy, tip and hash rate wording in every language (the translators' notes list the choices), the Chinese and Japanese ordinals ("第{n}次" for halvings), Korean "탐색기", Russian "Предложение" for Supply, Arabic "الميمبول", and French `hashes` without a plural.

### Desktop app (`apps/desktop`)

Checked 2026-12-11 with the Codex CLI (`codex exec --skip-git-repo-check`), independent of the translators (twelve Sonnet runs, one per language). Each language was sent 64 safety-critical strings of the desktop app with their English sources, asking for a back-translation and any change of meaning: the recovery words and backup reminder (never checked, last checked, "nobody can restore this wallet"), the passwords (wallet password "used once and never stored", RPC password and where it is saved), the offline signer (the note that the app does not turn the network off, "do not sign", the signer checks again, "this wallet cannot spend", the output verdicts, the watch-only hint), mining (processor use, the share, paused on battery, start and stop), incoming connections (what the switch opens, the router steps, the firewall), what a remote node learns and the plain HTTP warning, pruning ("a wallet cannot be restored from its recovery words on a pruned node"), the diagnostics file, the update check, running in the background, and the payment notifications. Pass 1 checked every item; flagged strings were rewritten with the corrections and only those were sent again (pass 2).

| Language | Items checked | Flagged in pass 1 | Rewritten | Pass 2 |
|---|---|---|---|---|
| es | 64 | 0 | 0 | |
| pt-BR | 64 | 0 | 0 | |
| fr | 64 | 0 | 0 | |
| de | 64 | 0 | 0 | |
| zh-CN | 64 | 0 | 0 | |
| ja | 64 | 1 | 1 | 0 flagged |
| it | 64 | 0 | 0 | |
| tr | 64 | 4 | 4 | 0 flagged |
| ko | 64 | 3 | 3 | 0 flagged |
| ru | 64 | 0 | 0 | |
| ar | 64 | 0 | 0 | |
| sq | 64 | 0 | 0 | |

Notes:

- **Meaning changes found and fixed:** Korean "This wallet cannot spend" had been written as "This wallet cannot be used" (`app.this_wallet_cannot_spend`), and the Korean watch-only hint called a spending wallet a "usable wallet"; Turkish had weakened "Keep the computer offline yourself" to "keeping the computer offline is up to you" (`app.cold_mode_note`, `app.the_app_opens_no_connection_in`); Korean had called a pruned node a "cleaned-up node". The pruning sentence of Japanese and Turkish was reworded so that the size limit applies to the stored blocks.
- English source fixed while translating: `app.deletes_old_blocks_above_a_size` ended "always keeps the newest {v0}." with no noun; it now says "{v0} blocks". The comparison of the screen's English with its former fragments ("Use " + restore + " instead of " …) also made the sentences that held a path, a command or a bold word into whole texts with `{path}`, `{command}` and `<b>` (`rich()` in `src/i18n/rich.tsx`), so a language can order them as it needs.
- Native speakers should still read the screens before a language is announced. Points the translators could not settle: "signer" (the device or program that signs; no glossary entry; "Firmatario", "Офлайн-подписант", "جهاز توقيع", "서명기", "imzalayıcı"), "watch-only" (French "Lecture seule", Italian "Solo osservazione"), "pruned node" (German "Pruned Node", Arabic "مشذّبة", Korean "가지치기", Turkish "budanmış"), and the column heading "What it does" over an output's verdict.

Second pass on the final texts with `gpt-6-luna` (a fresh Codex call per language, its own prompt, back-translation and meaning changes, 2026-12-11): 64 items in each of the twelve languages, 0 flagged. Before it, an extra pass on another model (`gpt-6.1-sol`, run before the owner's rule to use `gpt-6-luna` only) had flagged three strings that were corrected and are in the texts luna saw: Japanese and Korean `model.it_could_lie_about_the_chain` (the network "you chose" had become the network "the node chose") and Brazilian Portuguese `model.pays_out_of_this_wallet` ("Paga para fora desta carteira"); one flag on Chinese `app.restore_hint` was declined ("bundle" is the English word). The first pass above was run with the `codex` on PATH, whose model is not recorded.

### The web wallet (`apps/wallet-web`, 2026-12-12)
All 1 334 keys (`en.ts` with `en-browser.ts`) in the 12 other languages, one file per language in `apps/wallet-web/src/i18n/`;
see `docs/WALLET.md`, "Translations". Drafts by Codex (gpt-6-luna) in 12 chunks of about 113 keys with the glossary; each draft was
validated for keys, placeholders and markup before it was kept. The safety check was a separate fresh-context Codex call per
language (gpt-6-luna, back-translation and meaning changes) over the 649 keys that speak of recovery words, passwords,
sending, fees, swaps, refunds, backups, keys, addresses and warnings. It flagged 6 to 17 per language (ar 17, ru 16, pt-BR 15,
it 14, ja 13, sq 12, ko 11, de 9, es 9, tr 8, fr 6, zh-CN 6; 136 in all) and each corrected text it proposed was applied after the
placeholders were checked again. Examples: "release keys" read as generic keys, an added reason for a session ending, "kept" for
"keep the swap" read as "continue", "claim" as a right instead of the claiming transaction. The swap screens name Bitcoin and
Ethereum as the English source does (the website's no-other-coin rule is for the website). The failures that `ltr-walletd`
and the swap service send are worded from catalogue sentences by reason, and counted texts have the plural forms of each
language: see "Errors in the reader's language and plural forms" below (health findings are still matched by their
English opening words). Amounts in Arabic sentences are isolated as left-to-right units. Terms for native review: the swap vocabulary (maker, quote, claim, refund) in every language, Albanian
and Turkish wording around LTR, Korean and Japanese wording of "recovery words" and "Regtest".
Checks: `e2e/languages.spec.ts` (13 languages, 8 screens each, desktop and phone: lang and dir, no catalogue key shown,
nothing wider than the screen, axe on Settings, the menu in Settings and the header remembered across a reload, Arabic code
and hashes left to right); Arabic and Japanese screenshots at 1280 and 412 px reviewed.

### Biometric unlock in the Android app (2026-12-12)

24 new keys of the web wallet (`biometric.*` and `unlock.or_use_the_password`: the unlock screen's fingerprint or face
button, Settings' "Unlock with fingerprint or face", the reasons it turns itself off, why the password is needed this
time, and the titles and button of the phone's biometric prompt, which the page passes to the app) in the 12 other
languages. Drafts by the Codex CLI on `gpt-6-luna` (three calls of four languages, with each catalogue's own words for
wallet, password, unlock, recovery words and Settings, and the glossary), validated for keys, the `{detail}` placeholder
and the ellipsis. Then a separate fresh-context `gpt-6-luna` call per language: a back-translation of each item and any
change of meaning against the conditions of the English (five failed attempts, at least every three days, what turns it
off, the password sealed by a key only the fingerprint or face can use, what still needs the password). It flagged 60 of
288 (es 15, sq 14, pt-BR 12, de 4, fr 3, ru 3, zh-CN 2, ja 2, ar 2, it 1, tr 1, ko 1), and each corrected text was applied
after the placeholders were checked again, but one: Spanish `biometric.dismiss`, which the checker read as the prompt's
button and wanted as "Cancelar"; it closes the notice on the unlock screen, so it is "Cerrar". Meaning changes found:
German and Brazilian Portuguese had "was turned off" where the English says it turned itself off (now "automatisch",
"automaticamente"); Chinese and Korean added "in a row" to the five failed attempts (removed: the English does not say
it); Japanese `biometric.prompt_turn_on` had dropped "turn on"; French, Spanish and Brazilian Portuguese "after five
failures" now say failed biometric attempts. Wording: Spanish and Brazilian Portuguese name face unlock as phones do
("reconocimiento facial", "reconhecimento facial"); Albanian uses the catalogue's "zhbllokoni" (33 uses) instead of
the glossary's "shkyç". For native review: the face-unlock wording in every language, Russian "данные распознавания
лица", and how each language names the prompt's "Use the password" button next to Android's own prompt.

### Swap screen: swaps while the wallet is locked (2026-12-12)

`swap.swaps_wait_while_the_wallet_is_locked` (the Swap screen's help panel, shown on encrypted-database wallets) said swaps wait while the wallet is locked. After the security fix open swaps keep claiming, refunding and raising fees while locked, and only after the app restarts wait for the next unlock (pre-signed Bitcoin refunds still go out), so the English text and the twelve translations were rewritten (the key is unchanged). Drafted by the Codex CLI on `gpt-6-luna` (one call, with each catalogue's own words for claim, refund, fee and lock), then a separate fresh-context `gpt-6-luna` call per language gave a back-translation and any change of meaning against the three points of the English (open swaps do not stop; only a restart waits for the next unlock; signed Bitcoin refunds still go out). 11 of 12 drafts were flagged, all for term consistency with the catalogue ("claim" rendered as collect, demand, redeem or purchase; "refund fee" wording), none for a change of the safety meaning; the reviewer's sentences were applied (Spanish unchanged). `swap.attention_refund_stuck` ("Unlock the wallet so it can raise the fee") said the same thing about fee raises and got the same treatment (second sentence now: the wallet raises the fee by itself, even while locked; after an app restart, unlock it first); the checker asked each language to say "even while locked" explicitly, and its sentences were applied. `unlock_the_wallet_to_continue_this_swap` and `unlock_the_wallet_so_it_can_raise_the_fee` are shown only for a swap whose keys are not in memory, which now means after a restart, and stay as they are.

### Swap screen: the Ethereum pairs (2026-12-12)

34 new keys of the web wallet (the ETH and USDC pairs of the Swap screen: "Your Ethereum address", what to send to the
swap address and the gas, the sending on to the user's address, the 7-hour refund of the Ethereum pairs, the pairs'
reasons for waiting, the Ethereum notices, `err.swap_ethereum_address_invalid`) and 2 of the desktop app (Settings'
"Ethereum servers for swaps" and its hint) in the 12 other languages. Drafts by the Codex CLI on `gpt-6-luna`, one call
per language with that catalogue's own words for swap, maker, lock, claim, refund, deposit address and the Bitcoin
pair's texts, validated for keys, placeholders and names. Then a separate fresh-context `gpt-6-luna` call per language:
a back-translation of each of the 36 items and a correction for any change of meaning, placeholder, name or term. It
flagged 36 (ko 22, pt-BR 4, ar 2, de 2, es 2, tr 2, sq 1 written inline, fr/it/ja/ru/zh-CN 0). Applied: the Albanian
draft's stray `{maker}` (removed, as the checker wrote it), Portuguese "o endereço" before the address of the sending
on. Spanish "sending on" became "Reenviando/Reenviado a" (forwarding) rather than the checker's "a continuación".
Declined: Korean's 22 (each asked to write Ethereum in Hangul, 이더리움; names stay in Latin letters as written,
Rules 1, though the Korean catalogue's older swap texts write 비트코인 and 이더리움, and the Russian ones Биткоин); the
Arabic two (the proposed لاحقًا means "later", which changes the meaning); the German two and four Portuguese and Turkish
items (identical to the draft, or an optional article).

### Coin and network names written as in English (2026-12-12)

The owner's rule (Rules, 1) covers Bitcoin, Ethereum, Ether, USDC and USDT, and the web wallet's swap texts broke it: 61
strings wrote Bitcoin in the local script (Korean 24, Russian 21, Chinese 8, Japanese 8; the earlier note on the Ethereum
pairs, which left Korean's 비트코인 and 이더리움 and Russian's Биткоин, is superseded) and 6 Turkish ones put an apostrophe
suffix on it ("Bitcoin'i", "Bitcoin'iniz"). Every app's catalogues in the 13 languages were scanned for any other spelling of the five names, also lower case
and with endings: the other languages were clean. Rewritten with
the name unchanged and the sentence built around it: Russian puts the name after the noun that carries the case
("адрес Bitcoin", "кошелька Bitcoin", "монеты Bitcoin" for "Биткоины"); Turkish says "Bitcoin tutarınız", "Bitcoin tutarını"
(the amount takes the ending, not the name); Korean says "Bitcoin 주소", "Bitcoin 코인을", "Bitcoin 체인을" (a noun between the
name and the particle, also for Ethereum in 5 more texts); Chinese and Japanese set the name between spaces (about 80
texts of the wallet and desktop, spacing only, also ETH and USDC beside Chinese and Japanese text); Arabic "ETH وUSDC" became
"ETH و USDC" (4 texts). Drafts: the Codex CLI on `gpt-6-luna`, one call per language with the rule, the current wording and the
English source. Check: a separate fresh-context `gpt-6-luna` call per language (back-translation, meaning, placeholders,
names; 68 texts) flagged 8. Applied: Korean "LTR을" to "LTR 코인을" in two texts, Korean "spends" as "지출" instead of
"사용" and the Korean "from any wallet" sentence, Russian "enter the address the wallet claims to" (now says the wallet sends
the coins to it), Japanese "your Bitcoin" restored and "LTR を Bitcoin と". Declined: Japanese "does not use it
automatically" for "spend" (the same wording as before the change). The kit's test (`t.test.ts`, "keeps the coin and network names as written") covers a kept name, a transliteration, a
transliteration beside the Latin name, an apostrophe suffix, a joined word, and "Ethereum" not reading as "Ether" with an ending.

### Swap card: the desktop and Android apps (2026-12-12)

The browser wallet's Swap card named only the desktop app ("Swaps run in the Lataris desktop app.", button "Get the
desktop app"). With swaps on in the Android app it says "Swaps run in the Lataris desktop and Android apps."
(`dashboard.swaps_run_in_the_lataris_desktop_and_android_apps`, one new key) and its button reuses
`swap.get_the_lataris_app` ("Get the Lataris app", already in every catalogue); the two old keys are gone from all 13.
Drafts by the Codex CLI on `gpt-6-luna` (one call for the 12 languages, given each catalogue's old card line, its
`err.swaps_elsewhere`, which says the same thing as an error, and the button's text), then a separate fresh-context
`gpt-6-luna` call: a back-translation of each, any change of meaning (one app instead of two, "available", "only") and
the names. None flagged; "Lataris" and "Android" stay in Latin letters, undeclined, in all 12.

### Swap screen: withdrawing what the contract holds, and the Ethereum address's checksum (2026-12-12)

5 new keys of the web wallet in the 12 other languages, from review E's fixes of the Ethereum pairs: what the contract
holds for a swap whose payment failed (`swap.attention_owed`, `swap.next_your_wallet_withdraws_what_the_contract_holds`,
the button `swap.withdraw_now`) and the address field's EIP-55 check (`swap.the_address_checksum_does_not_match`, and
`swap.check_it_against_your_wallet`, which shows a lower-case address back in its checksum form). Drafts by the Codex CLI
on `gpt-6-luna`, one call per language with that catalogue's own Ethereum-pair texts, validated for keys, placeholders
and names; then a separate fresh-context `gpt-6-luna` call per language: a back-translation and a correction for any
change of meaning, placeholder, name or term. It flagged 3. Applied: Korean "코인" for what the contract holds (the draft
had "금액", amount), and Korean "holds them for you" made explicit ("사용자를 위해"; the checker's own sentence had left it
out again). Declined: Albanian "Tërhiqni tani" (the catalogue's buttons use the singular, "Rimburso tani", "Anuloje
këmbimin"). Japanese and Chinese set Ethereum apart by a space ("Ethereum ウォレット", "你的 Ethereum 钱包"), as Rule 1
asks on main.

### Website: the main network first (2026-12-12)

The site now leads with the main network (home, Download, Wallets, Explorer, header and footer) and keeps the testnet
on a page of its own. 35 keys of the website's catalogue, in the 12 other languages (420 texts): 19 changed
(`route.testnet.description`, `route.faq.description`, `route.wallets.description`, `dd.first_run`, `home.join.title`,
`.text` and `.link`, `download.first.after`, `wallets.web.p1`, `node.networks.testnet.use`, `node.start.p1`,
`testnet.lede`, `testnet.warn`, `security.report.test`, `faq.get.a`, `faq.live.q` and `.a`, `faq.no-peers.a1`,
`faq.keeps.wallet`) and 16 new (`doc.swaps`, `home.join.testnet`, `download.first.testnet`, the swaps section of Wallets
`wallets.swaps.*`, `testnet.services.wallet`, and the FAQ's `faq.ltr.*`, `faq.genesis.*`, `faq.networks.*`). The coin
names Bitcoin, Ether and USDC appear only in `wallets.swaps.p1` and `faq.ltr.a`, where a swap is described, written in
Latin letters in all 13 languages (the site's tests enforce both: nowhere else, and not transliterated).
Drafts: the Codex CLI on `gpt-6-luna`, one call per language with the English, the language's current text of each
changed key and its own wording of the related terms. Check: a separate fresh-context `gpt-6-luna` call per language
(back-translation, meaning, placeholders, markup, names, the language's own term for the test network); it flagged
51 texts. Applied: the term for the test network written as a common noun in running text where the draft capitalised
it (Spanish, Portuguese, Italian), Spanish "te permite iniciar sesión" and the same sign-in sentence in Portuguese,
Italian and Russian, French "Bitcoin" without an added article, Italian "riscattare" for "taking" a coin, Chinese
(the Testnet link text, and a sentence the draft had added to the FAQ answer on how to get the software: "you can
also get LTR by exchange"), Albanian (4 texts), Turkish (4 texts). Declined: Italian "only in the two hours before" for "only from
two hours before" (it reverses the sentence), German "each to a hash" for "one hash" (the sentence says both coins are
locked to the same one), and 9 Turkish flags that asked for no ending on the common noun "test ağı" or on "seed" and
"faucet", whose own corrected texts kept "Lataris’i". My own fixes after the check, by Rule 1: Turkish "Lataris’i",
"LTR’yi" and "USDC’yi" (5 texts, rephrased with "ile" and "arasında"), Korean particles set directly on Lataris, LTR,
Bitcoin or USDC (8 texts, a noun now stands between: "LTR 코인을", "Lataris 소프트웨어를"), Japanese names set between
spaces, German "gegen" for "in" in the swap sentence, and Japanese "only from two hours before". A script
checked every draft before it was applied: the key set, the placeholders, the link targets, the code spans and bold
marks equal to the English, and the three names in the two swap texts. The Codex binary of 0.177.1 was replaced by
0.177.4 during the work; the second half of the checks ran on it.

### Split recovery words (2026-12-21)

The screens for splitting the recovery words into sheets (create, check, restore, print, Settings) added 60 keys to
the wallet's catalogue, in the 12 other languages (720 texts): 46 `sheets.*` keys and 14 `err.*` keys, one per
refusal reason of the sheets (`err.share_unknown_word`, `err.share_length`, `err.share_checksum`, `err.share_invalid`,
`err.shares_mixed_sets`, `err.share_duplicate`, `err.shares_too_few`, `err.shares_too_many`, `err.shares_groups`,
`err.shares_digest`, `err.shares_not_wallet`, `err.shares_iteration_exponent`, `err.split_parameters`,
`err.no_recovery_words`). Translated literally against the glossary; Lataris and LTR are never changed or declined,
and the recovery words themselves are never translated. Arabic words and numbers stay left to right.

**One word for "sheet" per language, used in every text:** English sheet, Spanish hoja, Brazilian Portuguese folha,
French feuille, German Blatt, Simplified Chinese 备份页, Japanese シート, Italian foglio, Turkish sayfa, Korean 시트,
Russian лист, Arabic ورقة, Albanian fletë.

**Safety-critical sentences** (translated literally, same meaning in every language):
- `sheets.any_t_of_n_restore`: any T of these N sheets restore the wallet; one sheet alone restores nothing.
- `sheets.either_the_words_or_sheets_restore`: either the 24 words or any T of the N sheets restore the wallet;
  whoever holds enough sheets to restore it holds the wallet.
- `sheets.passphrase_never_on_a_sheet` and `sheets.this_wallet_has_a_passphrase`: a passphrase is never on a sheet;
  keep it separately; it is needed, with the sheets, to restore the wallet.
- `sheets.sheets_do_not_match`, `sheets.your_sheets_restore_this_wallet`, `sheets.sheet_n_of_total_any_t_restore`
  (the printed title) and `sheets.keep_each_sheet_in_a_different_place`.

**Check:** a fresh-context `gpt-6-luna` call per language (12 calls; the English and the language's text of these
eight keys, asking for a back-translation and any change of meaning). No language changed the meaning of the
sentences on what restores the wallet, that one sheet restores nothing, that whoever holds enough sheets holds the
wallet, or that the passphrase is on no sheet. Flagged and applied: the printed title `sheet_n_of_total_any_t_restore`
now names the noun after the number in Spanish, French, German, Italian and Albanian ("any 2 sheets restore", as the
English sentence reads once filled); Italian "Chiunque abbia" for "whoever holds" in `either_the_words_or_sheets_restore`.
Declined: Spanish "bastan" (the verb is a rewording; "restauran" is the English verb).

**For native review** (the wording is correct to the glossary but a native speaker should read it once; none is a
doubt about the safety meaning):
- All languages: `sheets.sheet_n_of_total_any_t_restore`, the short title printed on each sheet.
- Chinese (zh-CN): the choice of 备份页 for "sheet" and `sheets.any_t_of_n_restore`, `sheets.either_the_words_or_sheets_restore`.
- Japanese (ja): the loan word シート for "sheet", and `sheets.either_the_words_or_sheets_restore`.
- Korean (ko): the loan word 시트 for "sheet", and the particles in `sheets.any_t_of_n_restore`.
- Turkish (tr): `sheets.any_t_of_n_restore` and `sheets.either_the_words_or_sheets_restore` (word order and suffixes around the numbers).
- Arabic (ar): numbers and plurals around ورقة in `sheets.any_t_of_n_restore`, `sheets.sheet_n_of_total_any_t_restore` and `err.shares_too_few`.
- Russian (ru): case of лист after numbers in `sheets.any_t_of_n_restore` and `err.shares_too_few`.
- Albanian (sq): `sheets.either_the_words_or_sheets_restore` and `sheets.sheet_n_of_total_any_t_restore`.
- Brazilian Portuguese (pt-BR) and Spanish (es): "folha" and "hoja" for a sheet of paper with words, in all 46 keys.

### Shared wallets (2026-12-21)

The screens of the shared wallet (2-of-3 and other M-of-N; `apps/wallet-web/src/pages/Shared*.tsx`): 155 new keys,
`shared.*` and 15 `err.multisig_*`, `err.cosigner_keys_needed`, `err.setup_id_*`, `err.not_multisig` sentences, in the
12 other languages (1,860 texts). One word per language, used in every text:

| Language | cosigner | shared wallet | fingerprint | key file | setup file |
|---|---|---|---|---|---|
| es | cofirmante | billetera compartida | huella | archivo de claves | archivo de configuración |
| pt-BR | cossignatário | carteira compartilhada | impressão digital | arquivo de chaves | arquivo de configuração |
| fr | cosignataire | portefeuille partagé | empreinte | fichier de clés | fichier de configuration |
| de | Mitunterzeichner | gemeinsames Wallet | Fingerabdruck | Schlüsseldatei | Einrichtungsdatei |
| zh-CN | 共同签名者 | 共享钱包 | 指纹 | 密钥文件 | 设置文件 |
| ja | 共同署名者 | 共有ウォレット | フィンガープリント | 鍵ファイル | セットアップファイル |
| it | cofirmatario | portafoglio condiviso | impronta | file delle chiavi | file di configurazione |
| tr | ortak imzacı | ortak cüzdan | parmak izi | anahtar dosyası | kurulum dosyası |
| ko | 공동 서명자 | 공유 지갑 | 지문 | 키 파일 | 설정 파일 |
| ru | соподписант | общий кошелёк | отпечаток | файл ключей | файл настройки |
| ar | شريك التوقيع | محفظة مشتركة | البصمة | ملف المفاتيح | ملف الإعداد |
| sq | bashkënënshkrues | portofoli i përbashkët | gjurma | skedari i çelësave | skedari i konfigurimit |

Safety-critical sentences (the meaning must be the same in every language; the English is the source):

- `shared.threshold_means`: "Any {m} of the {n} devices must sign each payment. One device alone cannot spend."
- `shared.threshold_one`: "Any one of the {n} devices can sign and spend alone. No second signature stops a payment."
- `shared.these_24_words_are_your_share`: the 24 words are this device's share; with the words of enough other cosigners
  and the setup file anyone can take the coins; without them this device's share cannot be recovered.
- `shared.compare_it_on_every_device`: "Compare the fingerprint on every device."
- `shared.this_page_cannot_prove_it`: "This page cannot prove that the fingerprint it shows is the real one."
- `shared.the_fingerprint_is_the_same`: "The fingerprint is the same on every device" (the tick before the last step).
- `shared.threshold_all`: "All {n} devices must sign each payment. One lost device locks the coins for good, unless that
  person restores it from their 24 words and the setup file."
- `shared.check_on_the_command_line`: the command to run on the computer of the wallet service, and `multisig.setup_id`
  (the command, its options and `multisig.setup_id` stay as written; `shared.command_data_folder` too).
- `shared.every_cosigner_keeps_the_setup_file`: each cosigner keeps two things, their own 24 words and the setup file;
  together they restore that cosigner's wallet; the words alone cannot.
- `shared.setup_file_not_saved`: without the setup file, the 24 words do not restore this wallet.
- `shared.the_key_file_holds_only_public_keys`: nobody can spend with it; one key file alone does not show the wallet's
  addresses; the key files of all cosigners together, or the setup file, show all of them, and so every payment.
- `shared.discard_warning`: if a shared wallet already uses the key file, the keys must not be discarded; `shared.discard_kept`:
  they are not deleted, but stay in the wallet folder, locked with their password.
- `shared.compare_the_restored` and `shared.this_is_my_shared_wallet`: all 40 digits, compared with another cosigner's wallet.
- `shared.each_device_counts_addresses`: two devices can show the same next address; the coins arrive either way; addresses
  are given to payers from one device only.
- `shared.not_signed_because_refused` and `signer.refusal_false_change`: the device will not sign a payment whose change
  goes to an address that is not the wallet's own.
- `err.setup_id_mismatch`: the two fingerprints differ; nothing is made.

For native review (a person who reads the language, before a release that offers these screens to its speakers):
the five terms above in every language; `shared.threshold_means` and `shared.threshold_one` (that "one device alone
cannot spend" and its opposite read unmistakably different); `shared.these_24_words_are_your_share`;
`shared.this_page_cannot_prove_it`; `shared.every_cosigner_keeps_the_setup_file`; Arabic and Chinese in particular
(right-to-left order of the grouped fingerprint and of "{m} of {n}").

Drafts: the Codex CLI on `gpt-6-luna`, one call per language with the English, the glossary above and these rules.
A script checked every draft: the key set, the placeholders equal to the English, valid JSON.

Checked string by string on 2026-12-21: each of the 155 new texts in each of the 12 languages was read against the
English and against how that catalogue already says the same things (1,860 texts read). A script (key set, placeholders,
text identical to the English, exclamation marks, one word per term) found no missing key, no placeholder mismatch and
no exclamation mark; the five terms above are used in every text of every language (what looks like a difference is
only case, number or the definite article). `shared.these_24_words_are_your_share` ends where the page adds
`create.only_now` ("only now") the same way as the ordinary create screen: that sentence is now one key, with
`**only now**` marked for emphasis (the screen splits on `**` and sets the marked part in `<strong>`), in all 13
languages; `create.only_now` stays for the ordinary create screen.

Corrected (texts changed, of 155): es 8, pt-BR 6, fr 8, de 5, zh-CN 20, ja 6, it 21, tr 7, ko 5, ru 5, ar 8, sq 6 (105
in all). The notable ones:

- "Any {m} of the {n} devices" (`shared.threshold_means`, `threshold_one`, `welcome_door`): pt-BR and ja said "at
  least {m}" ("Pelo menos", "{m}台以上"); ko lost "any" and said the payment cannot be "used" instead of the coins;
  de, es, fr, it, sq, tr, ar had ungrammatical or weaker wordings ("Beliebiges einzelnes Gerät von {n}", "Cualquier
  grupo de", Albanian "{m} nga {n} pajisjet", Arabic "{n} أجهزة" after a number that can be 11 or more). All now say
  that any {m} devices, whichever they are, must sign, and that one device alone cannot spend.
- "No second signature stops a payment" (`threshold_one`): ja and ko had said the second signature cannot stop it, the
  opposite; now "there is no second signature that stops a payment".
- `shared.these_24_words_are_your_share`: ar said "your share" instead of this device's share; tr, de, fr, ja, ko, zh-CN
  ended in words that did not read with the bold "only now" that the page appends; es, pt-BR and zh-CN named
  "enough other cosigners" without "other" or with the wrong pronoun.
- Terms: zh-CN used "恢复词" and "QR 码" in places; the catalogue says "恢复助记词" and "二维码", now used. it: straight
  apostrophes became the catalogue's typographic one (’). ar: "change" is "الباقي" as elsewhere in the catalogue, not
  "التغيير". ru: "{m} соподписантов" did not agree with the number, rephrased. pt-BR "Passe" / "repasse" made one verb.
- `err.multisig_cosigner_count` (tr said "between {max} and 2"), `err.multisig_keys_missing` ("neither ... nor" read as
  both missing), `err.multisig_key_gap`, `err.setup_id_mismatch` (sq "Gjurmë ... është"), `shared.sign_lede` (what the
  page signs, in es, fr, it; tr said where the payment goes, not what it pays), `shared.no_signature_added`
  (the signature added no signature), `shared.not_a_key_file` (tr quoted a button that is worded differently).

For native review (language, key, why): not repeated for the five terms in every language, which still need a native
reader.

- all: `shared.threshold_means`, `shared.threshold_one`: "any {m} of {n}" next to "one alone cannot spend" must read
  unmistakably.
- ar: `shared.these_24_words_are_your_share`, `shared.threshold_means`, `shared.n_of_m_signatures`: number agreement,
  and order of the Latin placeholders in the right-to-left sentence.
- zh-CN: `shared.m_of_n`, `shared.n_of_m_signatures` ("{m} / {n}"), "设置文件" for the setup file (also means "settings
  file").
- ja: `shared.m_of_n` ("{n}台中{m}台"), `shared.these_24_words_are_your_share` (the whole sentence, now one text).
- ko: `shared.these_24_words_are_your_share` (whole sentence), `shared.welcome_door`.
- tr: `shared.these_24_words_are_your_share` (whole sentence),
  `shared.this_device_signs`, `shared.how_many_must_sign` ("imzacı" as a noun).
- ru: `shared.signed_by`.
- de, fr, zh-CN, ru, sq, it, es, pt-BR: `shared.these_24_words_are_your_share` (the whole sentence and where its
  emphasis `**...**` falls).
- es, pt-BR, it: `shared.welcome_door` ("any 2 of 3").
- sq: `shared.threshold_means`, `shared.threshold_one` ("Çfarëdo {m} nga {n} pajisje", "Cilado nga {n} pajisje").

Second pass (2026-12-23): 45 German and 42 Albanian texts of the shared wallet were in the informal register; they now
address the reader as the rest of the wallet does (Sie, ju). Two German texts were corrected with it: the password asked
for is the one chosen when the keys were made (`shared.key_file_again_lede`, `shared.your_keys_are_made_already` had read
as a password chosen for saving or opening). `shared.making_your_keys` now says only what is happening, in every
language, and the new `shared.making_your_keys_wait` ("This can take up to a minute on a slow computer. Keep this page
open.") stands above it while the keys are made. For native review: the German and Albanian texts once more, and
`shared.making_your_keys_wait` in all 12 languages.

Third pass (2026-12-24), with the restore of a shared wallet, the check of words after a setup cut short, the setup file
saved before "Continue", the order by key ID and the longer fingerprint. New: 41 keys (the restore, the setup file and
what is wrong with one, keys set aside, key files that cannot be used, the addresses each device counts, a payment signed
already, the refusals in a shared wallet's own words, and four `err.*` sentences). Reworded in every language: the 15
texts whose English changed. Reworded in single languages: "the password you chose when these keys were made"
(`shared.key_file_again_lede`, `shared.your_keys_are_made_already`; en, it, sq and, to the same meaning, the others), it
`shared.threshold_one`, sq `shared.no_signature_added`, `shared.signed_pass_it_on`, `shared.or_paste_or_scan`. Removed: 7 keys
no screen uses any more. A script checked every text: the key set, the placeholders and the emphasis marks equal to the
English.

Back-translation: the Codex CLI on `gpt-6-luna`, one fresh call per language (12 calls), over the 153 texts of a shared
wallet that speak of keys, words, files, fingerprints, thresholds or signing. Only the key, the English and the translation
were sent. Flagged: 39 of 1,836. One Albanian text (`shared.your_keys_are_made_already`) was missing from the answer; it was
read again by hand. No language had a threshold, a warning or a consequence turned round; the one change of meaning was
Japanese `shared.welcome_door` (it said that nothing is spent when a device is lost, not that the lost device alone cannot
spend).

- Applied (31): it `file_keys_repeated`; fr `restore_lede`; tr "the keys of cosigner {n}" in the five `err.multisig_*`
  sentences that name one ("{n} numaralı ortak imzacının anahtarları"), `key_file_again_lede` and, with it,
  `err.multisig_keys_exist`; ko `give_your_key_file_to_the_other_cosigners` ("your own key file"); de `err.cosigner_keys_needed`; ru
  `each_cosigner_is_one_device`, `keys_made_for_up_to`, `files_too_large_together`, `err.setup_id_length`; zh-CN a stray space
  before 二维码 (6 flagged, 11 corrected) and 丢弃 for "discard" (5); ar `signatures_missing`, `signed_by`, `threshold_all` (word
  order: the devices sign the payment); ja `welcome_door`; sq `threshold_means` (and `threshold_one` the same way),
  `file_keys_repeated`.
- Declined (8): it `threshold_means` ("{m} qualsiasi dei {n}" is right for any {m}); tr `err.setup_id_length` (the two numbers
  are in the right places); ko `signatures` (a label takes no plural), `the_key_file_holds_only_public_keys` (the same
  meaning), `this_device_makes_its_own_keys` (the English says "only the key file"), `err.multisig_key_repeated` ("두 번 이상" is
  "twice or more"); de `err.multisig_cosigner_count` ("zwischen 2 und 16" as a count takes the accusative); ru `n_keys` (a
  number after a colon).

Two more texts changed with it, in every language, because they were not true of a shared wallet: `err.no_recovery_words` (a
cosigner has 24 words, but no sheets are made of them) and `err.wallet_inconsistent` (a shared wallet also needs its setup
file). They and the texts corrected above went through a second pass, again one fresh `gpt-6-luna` call per language (12
calls, 60 texts): 8 flagged. Applied (4): de `err.cosigner_keys_needed` ("a wallet that holds no keys"), tr
`err.no_recovery_words`, ko `give_your_key_file_to_the_other_cosigners`, sq `err.wallet_inconsistent`. Declined (4): zh-CN 仅观察钱包 and ja
シート (the words of these catalogues), tr "vazgeçmek" for "discard" (the proposed "silmek" is "delete", and the keys are not
deleted), ru "знаков" for the digits of a fingerprint (they are figures and letters).

For native review, besides the lists above: `shared.threshold_all`, `shared.discard_warning`, `shared.restore_lede`,
`shared.compare_the_restored`, `shared.setup_file_not_saved` and `shared.each_device_counts_addresses` in all 12 languages; zh-CN
丢弃 (keys set aside, not deleted); ru `shared.keys_made_for_up_to`; ar `shared.signed_by` and `shared.threshold_all`.

### Shared wallets: later keys, large setup files, removal (2026-12-24)
Fourteen new keys and three reworded ones, in all 13 languages, translated literally by Claude with the words of each
catalogue: `shared.restore_on_the_command_line`, `restore_command_note`, `write_the_fingerprint_down`,
`setup_file_save_failed`, `no_room_for_more_keys`, `setup_file_would_be_too_large`, `after_a_theft`,
`remove_this_shared_wallet`, `remove_lede`, `remove_keeps_the_keys`, `no_address_was_given_out`, `err.wallet_has_history`,
`err.multisig_key_twice`, `err.upload_too_slow`; reworded: `shared.compare_the_restored`, `file_of_another_setup`,
`setup_file_too_large`. In single languages: "discard" (keys set aside, not deleted) is now tr "atmak" and sq "hedh", in place
of words that only said "give up"; pt-BR `discard_kept` names the keys' own password; it `threshold_one`.

Back-translation with one fresh `gpt-6-luna` call per language (12 calls, 214 texts): 23 flagged.
- Applied (12): the sentence "only they show that a setup file is the right one" could be read as the 24 words, so the English
  now says "only these digits", and 11 languages with it (flagged in es, pt-BR, de, zh-CN, it, sq); "The command line restores
  it" is now "restores the wallet from it" in every language (de, ko, sq); es and zh-CN `compare_the_restored` ("other digits
  can also mean"); sq `err.upload_too_slow` ("too long").
- Declined (11): es `file_of_another_setup` (the cosigner is one person); pt-BR `discard_kept` (the proposal is the same text);
  ja 取り除く for "remove" (4 texts: 削除 is "delete", and nothing is deleted) and `no_address_was_given_out` (the same
  meaning); ko `file_of_another_setup` (keys take no plural) and `write_the_fingerprint_down` (it does say the 40 digits); ru
  "знаков" (2) for the digits of a fingerprint (they are figures and letters).

The corrected texts went through a second pass (12 calls, 27 texts): 4 flagged, all declined: de "Stellen", ru "знаков" and ar
"خانات" are these catalogues' words for the digits of a fingerprint, and ja `setup_file_too_large` has the same meaning.

`shared.remove_keeps_the_keys` then changed once more, in every language: of the removed wallet's files only the one with the
24 words is locked with the password; its database, with the wallet's addresses, is not, unless it was encrypted.
Back-translation with one fresh `gpt-6-luna` call per language (12 calls, 36 texts): 8 flagged, and every language says what the
English says of the two files. Applied (2): zh-CN names the database in its last clause; ru "защищён паролем" for the locked
file. Declined (6): ja (no article to show, and the state is meant), tr "ortak cüzdanlarını" (one wallet of several keys, as in
`shared.welcome_door_pending`), ko (2, the same meaning), ar `shared.remove_lede` (the same condition), sq "presin". A second
call for zh-CN and ru: 1 flagged and declined (ru: the condition is the English one, as its own back-translation shows).

For native review: all of them in the 12 languages, first `shared.remove_lede`, `shared.remove_keeps_the_keys`,
`shared.after_a_theft` and `shared.write_the_fingerprint_down`; tr and sq "discard" (`shared.discard_*`).

### Desktop app: a file that could not be saved (2026-12-23)

One new key of the desktop app, `native.file_not_saved` ("The file was not saved. Choose another folder and try
again."), the message shown when a file of the wallet window (a key file, a setup file, a payment) could not be
written where the person chose. Translated literally by Claude in the 12 other languages with each catalogue's own
words for file, folder and "try again"; the desktop catalogue tests check it. For native review: all 12 languages.

### The pay page (2026-12-23)

The payment page of the wallet service (`apps/pay-page`, docs/PAY.md) has a catalogue of its own, `src/i18n`, in all
thirteen languages. Translated literally against the glossary; Lataris and LTR are never changed or declined, amounts
keep Latin digits, and in Arabic amounts, names and addresses stay left to right. The no-JavaScript lines of `index.html`
are the catalogue's `shell.noscript`; a test compares them. The page that the service itself shows for a link that leads
to no payment request (its reference was used with other details, it has expired, or no payment can be taken right now:
409, 410, 503 and 429) has its two headings and four texts in `bins/ltr-walletd/src/pay/refused.rs`, in the same
languages and terms.

**Terms**, one word per language in every text:

| Term | es | pt-BR | fr | de | zh-CN | ja | it | tr | ko | ru | ar | sq |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| shop | tienda | loja | boutique | Shop | 商家 | 店舗 | negozio | mağaza | 상점 | магазин | المتجر | dyqani |
| payment (seen, received) | pago | pagamento | paiement | Zahlung | 付款 | 支払い | pagamento | ödeme | 결제 | платёж | الدفعة | pagesa |
| confirmation | confirmación | confirmação | confirmation | Bestätigung | 确认 | 承認 | conferma | onay | 확인 | подтверждение | تأكيد | konfirmim |
| time to pay | plazo para pagar | prazo para pagar | délai de paiement | Zahlungsfrist | 付款时间 | 支払い期限 | tempo per pagare | ödeme süresi | 결제 시간 | время на оплату | مهلة الدفع | koha për të paguar |

**Safety-critical sentences** (same meaning in every language, compared word by word with the English):
- `state.confirmed`: "Paid.", shown only with all the confirmations asked for, for a payment that came in time; no other
  text of the page says that the request is paid.
- `state.confirmed_late`: the same for a payment that came after the time to pay: received, and the shop decides whether to
  accept it. "Received" is the word of `state.confirming`.
- `state.mempool`: the payment is seen and not confirmed. Korean said 확인 ("confirmed") for "seen"; it now says 감지
  ("detected"), and 확인 is kept for confirmations.
- `state.expired`: expired, and do not pay to this address any more. Spanish now reads "Ya no pagues a esta dirección",
  since "No pagues más" can also mean "do not pay a larger amount".
- `state.underpaid`, `state.underpaid_sums`, then `state.rest_pay`, `state.rest_small` or `state.rest_ended`: not paid in
  full; what arrived and what is missing; and what to do: pay the rest to the same address, or ask the shop, because the
  rest is too small to send or the time to pay has ended. The first sentence is now "not paid in full" in Spanish, Portuguese, French, Italian, Japanese, Korean,
  Arabic and Albanian, where it was a term such as "insufficient payment".
- `state.overpaid`: what arrived is more than the amount; ask the shop about the difference.
- `state.late`: the payment arrived after the time to pay; the shop decides whether to accept it.
- `shell.footer`: the page is served by the shop's own wallet service, and payments go directly to the shop.
- `state.unknown`: the payment cannot be shown, ask the shop. No language says or suggests that it is waiting.
- `state.dropped`, then `state.dropped_check`: a payment was seen but is no longer on the network, the shop has not
  received it, and look in the wallet before paying again. "Seen" is the word of `state.mempool` in each language,
  "received" the word of `state.confirming`.
- `err.retry`: this page cannot check the payment right now and tries again; if you have already paid, do not pay again. It
  says nothing about the payment itself. Korean uses 조회 ("look up"): 확인 is kept for confirmations.
- `pay.stale`: the code and the address are hidden until the page knows the state of the payment again. Korean avoids
  확인 here, which is kept for confirmations.

`gpt-6-luna` translated `state.unknown`, `state.dropped_check`, `pay.stale` and `pay.show`, and on 2026-12-24
`state.dropped`, `err.retry`, `state.confirmed_late` and the texts of `refused.rs`, back in a fresh session for each
language. Every back-translation had the English meaning, but for "payments cannot be taken" in Brazilian Portuguese,
which said "receber" (receive) and now says "aceitar" (accept); its remarks on style are in the native-review list. `pay.stale` was reworded in Albanian, Russian, Turkish, Arabic, Korean and Simplified Chinese,
where a page that "knows" or "learns" something read oddly: it now "gets" the state.

**For native review** (correct to the glossary; a native speaker should read each once):
- All languages: `state.expired`, `state.rest_ended`, `state.rest_small`, `state.overpaid`, `state.dropped`,
  `state.dropped_check`, `state.unknown`, `state.confirmed_late`, `err.retry`, `pay.stale`, and the texts of `refused.rs`.
- Japanese (ja) and Korean (ko): `pay.show`, which follows the heading `pay.how` (支払い方法, 결제 방법).
- Albanian (sq): `pay.stale` ("derisa kjo faqe të marrë përsëri gjendjen e pagesës").
- Korean (ko): `state.mempool`, and the particles around the amounts in `state.overpaid`.
- Turkish (tr): `state.overpaid` ("bu {amount} tutarından fazla") and `net.notice` (the network after a colon).
- Russian (ru): "new reference" on the 409 page is "новым номером заказа", since `pay.reference` is "Номер заказа".
- Spanish (es): "expired" on the 410 page is "venció", the word of `state.expired`; `gpt-6-luna` prefers "caducó".
- Albanian (sq): "in a minute" on the 429 page is "pas një minute"; `gpt-6-luna` proposed "pas një minutë".
- Arabic (ar): the order on the 409 page is "طلبية الشراء", to tell it from the payment request ("طلب الدفع").
- Russian (ru): `net.notice`, the case of the network's name after "относится к".
- Arabic (ar): `state.underpaid_sums` ("لا يزال ناقصًا") and `state.rest_small`.
- Japanese (ja): `state.underpaid` ("全額は支払われていません") and `state.mempool` (検知).
- Albanian (sq): `state.rest_small` and `shell.footer`.
- Brazilian Portuguese (pt-BR): `net.notice`, written as two sentences so that the network's name needs no article.
- Simplified Chinese (zh-CN): `state.underpaid` ("未付足") and `state.underpaid_sums` ("仍差").

### Korean word spaces in the browser wallet (2026-12-23)
85 Korean texts, nearly all of the browser wallet's own screens (`vault*`, `keepdata`, `openfile`, `othertab`, `tripwire`,
`dashboard`), had lost the spaces between their words. `gpt-6-luna` proposed the spacing for the 190 texts of those screens
and every other text with a long unbroken run; a text was taken only when it equals the old one with all spaces removed.
`catalogue.test.ts` refuses a run of ten or more syllables.

### The notice before a vault is made (2026-12-24)
Two keys of the wallet's catalogue, `vaults.notice_keys_not_rescuable` and `vaults.notice_keys_not_rescuable_confirm`, in
the twelve other languages: what the rescue rule does not cover, and the sentence its box is ticked under. "Rescue rule",
"broken" and "frozen" are the website's words of its Cryptography page in each language; ML-DSA-65 stays as written.

**Check:** a fresh `gpt-6-luna` call per language, both texts, asking for a back-translation and any change of meaning.
Seven languages had nothing flagged or a proposal equal to the text (es, pt-BR, fr, zh-CN, ja, tr, sq). Applied: Russian "in vaults of
both kinds" for "in a vault of either of the two kinds"; the conditional of the box's sentence in Korean and Arabic (the
Arabic with the wallet's own word for a vault). Declined: German plural "in Tresoren" (the English says "a vault");
Italian "violato" for "rotto" (the website says "rotto", and "schema" is masculine) with another word for the vault.

Arabic showed that a figure inside a hyphenated Latin name ("ML-DSA-65") was set apart as a number of its own, which
moves it to the other side of the name in a right-to-left line. `isolateNumbers` (`apps/ui-kit/src/i18n/bidi.ts`) now
leaves such a name whole.

Six more keys the same day: `vaults.coins_immature`, `vaults.sheet_missing`, `err.vault_height_too_far`,
`err.vault_recovery_key_own`, `err.vault_funding_unknown` and `err.vault_coins_immature`, one fresh call per language.
Nine languages had nothing flagged (es, pt-BR, fr, de, tr, ko, ru, ar, sq). Applied: Chinese 花费 for "spend", the word
of the other vault texts, in two of them. Declined: Japanese (the proposal equalled the text); Chinese without 请, the
catalogue's form of an instruction; Italian "di questo foglio" and "di quella persona", which add words where the
sentence is already clear.

One more key on 2026-12-25, `err.vaults_not_multisig`, for a shared wallet that is asked for a vault, with each language's
own words for the two. It was read once against the English in all twelve; no fresh `gpt-6-luna` call was made for it.

`vaults.replaces_waiting`, checked the same way: ten languages unchanged. Spanish was worded again, because the higher
fee could be read as the waiting payment's. Declined: Italian "questa Casseforti", a plural after a singular.
`vaults.spend_waits`, on the vault's card: eight languages unchanged. Spanish and Brazilian Portuguese now say that
the wait goes on, not that it is counted; Russian says "пока платёж не будет подтверждён"; Arabic names the payment
again, because the replacement could be read as the wait's. Declined: the capital letters of page titles inside a
sentence, Italian "Casseforti" for one vault, and Russian "продлите", because the button says "Обновить".

### Claims, dropped fundings and the vault scan (2026-12-24)
Fifteen new keys in the twelve other languages (`vaults.state_funding_dropped`, `vaults.state_claimed`, `vaults.claim_waits`,
`vaults.wait_ends_soon`, `vaults.renew_this_often`, `vaults.short_wait`, `vaults.funding_dropped`,
`vaults.do_not_pay_the_address`, `vaults.in_the_vault_checking`, `vaults.sent_dropped`, `vaults.catching_up`,
`vaults.scan_running`, `vaults.scan_stopped`, `err.vault_fee_rose`, `err.blocks_missing`) and seven whose English says more
now (`vaults.a_vault_is_found_again_from`, `vaults.warning_recovery`, `vaults.replaces_waiting`,
`vaults.the_recovery_keys_holder_finds_it`, `vaults.give_this_key_to_the_owner`, `vaults.the_wallet_looks_for_the_vaults`,
`err.vault_sheet_unavailable`).

Two languages had one word for two things. Brazilian Portuguese used "resgatar" for a claim by the recovery key and for
the rescue rule: a claim is now "reivindicar", in every vault text. Turkish used "kurtarma" for recovery and for the
rescue: the two texts about the rescue rule now say "geri kazanma"; the recovery key, words and sheet keep "kurtarma".

**Check:** a fresh `gpt-6-luna` call per language with all 22 texts, a back-translation and any change of meaning, and a
second one on what was changed after it. Applied: French "tant que ... n'est pas terminée" for "d'ici la fin"; German
"mit dem Inhaber" for "mit dieser Person"; Turkish names the payment that is dropped and the person who is named; Russian
"claimed with the help of the key", and "may be inexact" for "cannot be taken as final" (Albanian likewise "not
certain"); Arabic "this often" for "at this rate"; Chinese compares the fee with the one shown before; Japanese says that
the holder is taking the coins, not asking for them; Korean 취소 for "dropped", the word of the transaction page.
Declined: the capital letters of a term inside a sentence, as before; another word for a vault's funding where the
catalogue already says "deposit" (es, pt-BR, de, it, tr, zh-CN, ja); "rejected" for the French "abandonné" and "cancelled"
for the Albanian "hequr", because the history page uses those words for a dropped transaction; Turkish "kurtarılamaz" for the
rescue, the word the change removes; "içe aktarın", the catalogue's word for an import; "its holder" where the English
says "the recovery key can claim it".

### What a vault's spend leaves, and a sheet that reads far back (2026-12-24)
Nine new keys in the twelve other languages (`vaults.make_a_new_vault`, `vaults.claims_left`, `vaults.replace_costs_more`,
`vaults.taken_with_the_recovery_key`, `vaults.sheet_reads_again`, `vaults.sheet_reads_far`,
`vaults.read_these_blocks_again`, `err.vault_spend_changed`, `err.vault_sheet_reads_far`) and three whose English changed:
`vaults.renew_this_often` names a margin, `vaults.coins_left` no longer says to wait for a block, and
`vaults.do_not_pay_the_address` gave its last sentence to `vaults.make_a_new_vault`.

**Check:** a fresh `gpt-6-luna` call per language with all twelve texts, a back-translation and any change of meaning, and
a second one on what was changed after it. French and German had nothing flagged. Applied: Spanish "queda muy atrás";
Italian names the operation that is confirmed; Albanian "far in the past" for "far behind"; Arabic, a noun as the label;
Japanese names what is sent; Korean says that the coins are other than those shown before. Declined: "recovery key" for
the recovery words (pt-BR), which the English means; the polite plural on a box (tr, sq), because the other boxes have the
singular; Chinese without 已, and Japanese and Korean without the word for an amount, because the label stands before one;
Japanese 有効 and Korean 확정, the catalogue's words for "counts" and "confirm"; Russian without the coins, because "claims"
alone reads as complaints.

### A vault's next date, claims too dear to stop, and codes of 40 digits (2026-12-24)
Eight new keys in the twelve other languages (`vaults.the_recovery_key_can_claim_now_renew`, `vaults.part_claimable_now`,
`vaults.part_claimable_now_renew`, `vaults.claim_waits_renew`, `vaults.spend_waits_renew`, `vaults.claims_too_dear`,
`vaults.sheet_has_a_short_code`, `err.vault_claim_too_dear`) and one whose English changed:
`vaults.the_recovery_keys_holder_finds_it` says to compare all 40 digits. The texts that end in `_renew` are the sentences of
the keys without it, less the advice to close the vault. A "digit" of a code is one place of a hexadecimal number, letters
included: "Stelle", "hane", "знак", "خانة", "位", "桁", "자리".

**Check:** a fresh `gpt-6-luna` call per language with all nine texts, a back-translation and any change of meaning, and a
second one on what was changed after it (a third for one text in ja and zh-CN). Applied: closing the vault stands apart
from restarting the wait (ko, and likewise ja and tr); Chinese and Japanese order the parts of `vaults.claims_too_dear`
anew; Korean "the cost of stopping"; Albanian "out of a total of", and "all 40 digits" for "the 40 digits". Declined: the
capital letters of a term inside a sentence, as before (es, fr, it); "cannot stop" for "does not stop"; Brazilian
Portuguese "interromper" for "impedir", the word of `vaults.claims_left`; Russian "предъявить требование" for "забрать", the
catalogue's word for a claim, and "цифра" for "знак", because the codes have letters too; Spanish without the comma before
"o ciérrala"; and proposals on the parts of `vaults.the_recovery_keys_holder_finds_it` that did not change.

### Vaults in a shared wallet (2026-12-24)
One text changed in all 13 languages: `err.vaults_not_multisig` says "shared wallet", the name the screens give a multisig
wallet, where it said "multisig wallet". Only that noun changed, to the word of `err.not_multisig`, which the check of the
shared wallet's texts covers.

**Check:** none by a second model yet: the calls were over their limit until 2026-12-26.

### Website: shared wallets and the pay page (2026-12-24)

The Wallets page gained a section on shared wallets and one on the pay page (`wallets.shared.*`, `wallets.pay.*`,
`wallets.backup.shared`), and the sentences that changed with them (the home page, the developers page, two FAQ answers,
`wallets.multisig.p2`, the Wallets page's descriptions, `doc.pay`), in all 13 languages. Translated literally by Claude
with the terms of "Shared wallets" and "The pay page" above, and read back sentence by sentence against the English, the
thresholds, the two things each person keeps, the programs that do not have shared wallets and the shipping rule first.

One term added, **pay page**: es página de pago, pt-BR página de pagamento, fr page de paiement, de Zahlungsseite,
zh-CN 支付页面, ja 支払いページ, it pagina di pagamento, tr ödeme sayfası, ko 결제 페이지, ru страница оплаты,
ar صفحة الدفع, sq faqja e pagesës.

For native review: all of these texts in the 12 languages.

### Website: the two web wallets told apart (2026-12-24)

What only the web wallet of one's own `ltr-walletd` (and the desktop app) has was written as if
wallet.lataris.com had it too. New keys `wallets.web.p2` and `wallets.web.li7` to `li11`; `li2` to `li6`
rewritten; one sentence added to `wallets.coins.control`, `wallets.coins.labels`, `wallets.requests.li3`
and `wallets.confirmations.p1`; `wallets.backup.p3` now gives the command (no browser runs the restore
test); `wallets.qr.li2`, `security.limits.signin` and `developers.sdks.ts` say which web wallet. In every
language the words for "the web wallet that your own `ltr-walletd` serves" are those of
`wallets.shared.where`, and the "Choose coins" and "Move a payment" names stay as the wallet shows them.

### Wallet: confirming a restored swap's amount (2026-12-25)

Ten `swap.*` texts, in all 13 languages: the next step and the notice of a swap found through the recovery words,
and the panel that shows the amount found in the maker's lock and asks the user to confirm it. Translated literally
by Claude with each catalogue's existing words for swap, maker, claim, recovery words and wallet, and read back
against the English. No second model and no native speaker has read them.

A second reading by Claude changed two: the result after confirming says "by itself" in every language, not "now", with each
catalogue's own words for it, because the wallet may still wait for confirmations; and the Russian question.

For native review: these ten texts in the 12 languages, the particle after the amount in Korean (`swap.confirm_body`)
and the question "{amount} mi?" in Turkish first.

### A savings key that is not protected yet, before signing (2026-12-25)

Four new texts in all 13 languages, `signer.savings_open` to `signer.savings_open_unchecked_later`: an output pays a
savings key of the wallet where savings outputs are not protected yet, said by a wallet that follows the chain and by a
signer that follows none, each with the height or, where none is set, with "a later height" in its own sentence.
Translated literally by Claude with the words the catalogue already uses for savings, savings key, output, signer, chain,
height and wallet, and read back by the same model against the English: the output, the height, who can take the coin and
when, and the advice to check the height elsewhere before signing.

**Check:** a second reading of all twelve by Claude, not by another model. Applied: Albanian "diçka që del nga ky portofol"
for what leaves the wallet, since "dalje" is also the word for an output, and "ta dijë" for "tell".

To be checked by native speakers: these four texts in the 12 languages.

### Website: the desktop app's Tor setting and a node's own onion service (2026-12-25)

Five new texts in all 13 languages: `wallets.desktop.tor`, `node.desktop.tor`, `node.privacy.torcontrol`, `faq.ip.q` and
`faq.ip.a`. Translated literally by Claude. The setting has the name each desktop catalogue gives it
(`panels.use_tor`); node, peer, swap, chain and Run a node have the words of the website's catalogues. Tor is never
declined or given an ending; the Korean texts put a noun between it and a particle, as the desktop app does. The
English does not call Tor anonymous or untraceable, and no translation does.

**Check:** a second reading of all twelve by Claude, not by another model: what goes through Tor, that nothing connects
directly, who sees the IP address, what Tor does not hide, and that the phone apps have no Tor setting. One Chinese
sentence that used one verb twice was worded again. A third reading corrected one phrase each in Italian,
Turkish, Korean, Japanese and Albanian, and the Japanese `faq.updates.a`, which denied the generic User-Agent the English
names.

To be checked by native speakers: these five texts in the 12 languages.

### Website: the Community page (2026-12-21)

The new page `/community` was translated into the twelve other languages: 29 keys per language (the six `route.community.*` keys and the 23 `community.*` keys), placed after `route.developers.seo.description` and before the status block, with the comment `// ==== community`. The key `footer.community` was removed from all twelve catalogues, because the footer now takes the page's name from `route.community.label`.

Terms were taken from each catalogue as it stands: the recovery words from `wallets.backup.title`, the labels of Security, Mining and Testnet from `route.security.label`, `route.mining.label` and `route.testnet.label`, the security policy from `security.report.more`, GitHub's private vulnerability reporting from `security.report.p1` and `faq.report.a`, "how to contribute" from `developers.contributing.more`, "Improvement proposals" and the way "Lataris Improvement Proposal" is written from `developers.proposals.title` and `developers.proposals.p1`, and the words for node, mining, hash rates and block from the glossary and the mining page. The names Lataris, X, Telegram, Discord and GitHub stand unchanged in every sentence and were never given an ending. In Turkish the sentences were rephrased so that no name takes a suffix (so "GitHub’ın özel güvenlik açığı bildirimi" became "GitHub üzerindeki özel güvenlik açığı bildirimi"); in Korean "X의", "Lataris를" and the like were avoided ("Lataris X 계정", "Lataris Discord 서버 참여"); in Arabic و is written apart from a Latin name ("X و Telegram"). German and Italian write the page's name "Community", the same as English, as their footer already did, so `route.community.h1`, `.title` and `.label` belong in the `allowSame` list of `i18n.test.ts` in place of `footer.community`.

A script checked every key, link target and order, `**` pairs, search-text lengths, duplicate link words, the names and exclamation marks (0 problems). The warning `community.warn` and the two security sentences `community.security.p1` and `community.security.p2` went to the Codex CLI (`gpt-6-luna`, one fresh call per language) for a back-translation. It flagged four items. Applied: Russian `community.warn`, where "никогда не пишут первыми" left out whom they do not write to; it now reads "никогда не пишут вам первыми". Declined: Portuguese, German and Italian `community.security.p2`, where the second clause leaves out the verb "says" exactly as the English does ("and the security policy how a report is handled"); the meaning is unchanged. Korean and Arabic returned OK without a written back-translation.

For native review:

- All languages, `community.warn`: the everyday word for "seed phrase" in the brackets: es "frase semilla", pt-BR "frase-semente", fr "phrase mnémonique", de "Seed-Phrase", zh-CN "种子短语" (the catalogue's own 恢复助记词 already holds the everyday word 助记词), ja "シードフレーズ", it, tr and sq "seed phrase" left in English as people say it, ko "시드 구문", ru "сид-фразу", ar "عبارة البذرة".
- All languages, `route.community.h1`/`title`/`label`: the word for "Community" (de and it "Community", ar "المجتمع", sq "Komuniteti", ko "커뮤니티").
- All languages, `community.warn`: "admins" written as "administrators" (ar "المشرفون", ja and ko "管理者"); sq the sentence "Ajo që nuk është në këtë faqe nuk është zyrtare"; zh-CN "不在本页的，就不是官方渠道".
- tr, ko, ja, zh-CN, ru, ar: sentences where the name could not take an ending and were rephrased (`community.x.link`, the Telegram, Discord and GitHub link texts, `community.security.p1`).
- ru `community.involved.contribute`: the link "как принять участие" is the catalogue's own wording for "how to contribute" and reads vaguely alone.
- sq: "Mino." (`community.involved.mine`), and "si të kontribuoni" next to the informal "ti" of the other sentences.
- ar `community.github.issues`: "issues" left in Latin letters, as the catalogue does.
- zh-CN and ja `community.involved.mine`, `.node`: no space between the bold lead and the link, following the catalogue's use of CJK punctuation.
