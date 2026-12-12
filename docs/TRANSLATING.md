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

1. **Brand names stay exactly as written, in every language and script:** Lataris and LTR are never translated, transliterated, declined or given an ending. Rephrase the sentence instead (Turkish "Lataris cuzdani", never a suffix on the name; Chinese and Japanese keep Latin letters). `checkCatalogues` fails a text that loses the name or adds an ending or apostrophe suffix.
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

English is at `/`, each other language under its code (`/es/why`, `/pt-BR/download`, `/ar`), as one prerendered file per page and language (`vite.config.ts`, `src/seo.ts`): `<html lang dir>`, the page's own title and description, a canonical address, `hreflang` alternates for all thirteen languages and `x-default`, `og:locale`, a 404 per language (`/<lang>/404.html`) and a sitemap listing every page in every language. The deployed server must answer a missing address under `/<lang>/` with that language's `404.html`.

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

### RandomX texts (2026-12-12)

The proof-of-work change (ADR 0022) rewrote 15 website texts and added 10 (mining page, FAQ, home, how it works,
cryptography, developers). Each was drafted in all twelve languages by the Codex CLI on `gpt-6-luna`, checked
mechanically, then reviewed by a separate, fresh-context `gpt-6-luna` run against the glossary and each catalogue's
own terms. Pass 1 flagged 43 of 300 (mostly "free memory" read as disk space, "earlier block" read as "the previous
block", glossary words for node and test coins, the German catalogue's "minen"); the rewrites went through pass 2
(12 flagged, all glossary words) and pass 3 (1 flagged, the Chinese mining verb). Two Turkish sentences that declined
RandomX with an apostrophe were rephrased; `BRAND_NAMES` now holds RandomX, so the completeness check keeps it as
written in every language.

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
