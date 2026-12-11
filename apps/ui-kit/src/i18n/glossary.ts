// The glossary: the key terms of a wallet in all thirteen languages, chosen the way each language's
// mainstream wallets and exchanges say them, so a reader finds the word they already know. Catalogues use
// these words (docs/TRANSLATING.md): a screen that says "fee" says the same word everywhere in the same
// language. Lataris and LTR are not terms: they are never translated, and no other product is named here.
//
// Each row lists the term in the order of LOCALES: en, es, pt-BR, fr, de, zh-CN, ja, it, tr, ko, ru, ar, sq.
// Spanish is Latin-American (billetera, monto) and Portuguese is Brazilian. Nouns are in their dictionary
// form (German capitalised); a screen inflects or capitalises as its sentence needs.

import { LOCALES, type Locale } from "./locales";

type Row = readonly [string, string, string, string, string, string, string, string, string, string, string, string, string];

const ROWS = {
  wallet: ["wallet", "billetera", "carteira", "portefeuille", "Wallet", "钱包", "ウォレット", "portafoglio", "cüzdan", "지갑", "кошелёк", "المحفظة", "portofoli"],
  recovery_words: ["recovery words", "palabras de recuperación", "palavras de recuperação", "mots de récupération", "Wiederherstellungswörter", "恢复助记词", "リカバリーワード", "parole di recupero", "kurtarma kelimeleri", "복구 단어", "слова восстановления", "كلمات الاستعادة", "fjalët e rikuperimit"],
  password: ["password", "contraseña", "senha", "mot de passe", "Passwort", "密码", "パスワード", "password", "parola", "비밀번호", "пароль", "كلمة المرور", "fjalëkalim"],
  send: ["send", "enviar", "enviar", "envoyer", "senden", "发送", "送金", "invia", "gönder", "보내기", "отправить", "إرسال", "dërgo"],
  receive: ["receive", "recibir", "receber", "recevoir", "empfangen", "接收", "受け取り", "ricevi", "al", "받기", "получить", "استلام", "merr"],
  amount: ["amount", "monto", "valor", "montant", "Betrag", "金额", "金額", "importo", "tutar", "금액", "сумма", "المبلغ", "shuma"],
  fee: ["fee", "comisión", "taxa", "frais", "Gebühr", "手续费", "手数料", "commissione", "ücret", "수수료", "комиссия", "الرسوم", "tarifë"],
  confirmation: ["confirmation", "confirmación", "confirmação", "confirmation", "Bestätigung", "确认", "承認", "conferma", "onay", "확인", "подтверждение", "تأكيد", "konfirmim"],
  pending: ["pending", "pendiente", "pendente", "en attente", "ausstehend", "待处理", "保留中", "in sospeso", "beklemede", "대기 중", "в ожидании", "قيد الانتظار", "në pritje"],
  address: ["address", "dirección", "endereço", "adresse", "Adresse", "地址", "アドレス", "indirizzo", "adres", "주소", "адрес", "العنوان", "adresë"],
  address_book: ["address book", "libreta de direcciones", "agenda de endereços", "carnet d’adresses", "Adressbuch", "地址簿", "アドレス帳", "rubrica", "adres defteri", "주소록", "адресная книга", "دفتر العناوين", "libri i adresave"],
  balance: ["balance", "saldo", "saldo", "solde", "Guthaben", "余额", "残高", "saldo", "bakiye", "잔액", "баланс", "الرصيد", "gjendja e portofolit"],
  testnet: ["testnet", "red de prueba", "rede de teste", "réseau de test", "Testnetz", "测试网", "テストネット", "rete di test", "test ağı", "테스트넷", "тестовая сеть", "الشبكة التجريبية", "rrjeti provë"],
  faucet: ["faucet", "faucet", "faucet", "faucet", "Faucet", "水龙头", "フォーセット", "faucet", "faucet", "파우셋", "кран тестовых монет", "صنبور العملات التجريبية", "faucet"],
  test_coins: ["test coins", "monedas de prueba", "moedas de teste", "pièces de test", "Testmünzen", "测试币", "テストコイン", "monete di prova", "test coinleri", "테스트 코인", "тестовые монеты", "عملات تجريبية", "monedha provë"],
  mining: ["mining", "minería", "mineração", "minage", "Mining", "挖矿", "マイニング", "mining", "madencilik", "채굴", "майнинг", "التعدين", "minimi"],
  node: ["node", "nodo", "nó", "nœud", "Node", "节点", "ノード", "nodo", "düğüm", "노드", "узел", "العقدة", "nyje"],
  peer: ["peer", "par", "par", "pair", "Peer", "对等节点", "ピア", "peer", "eş", "피어", "пир", "نظير", "peer"],
  block: ["block", "bloque", "bloco", "bloc", "Block", "区块", "ブロック", "blocco", "blok", "블록", "блок", "الكتلة", "bllok"],
  transaction: ["transaction", "transacción", "transação", "transaction", "Transaktion", "交易", "トランザクション", "transazione", "işlem", "거래", "транзакция", "معاملة", "transaksion"],
  swap: ["swap", "intercambio", "troca", "échange", "Tausch", "兑换", "スワップ", "scambio", "takas", "스왑", "обмен", "مبادلة", "këmbim"],
  quote: ["quote", "cotización", "cotação", "cotation", "Kursangebot", "报价", "見積もり", "quotazione", "teklif", "견적", "котировка", "عرض السعر", "kuotim"],
  rate: ["rate", "tipo de cambio", "taxa de câmbio", "taux de change", "Wechselkurs", "汇率", "レート", "tasso di cambio", "kur", "환율", "курс", "سعر الصرف", "kursi"],
  refund: ["refund", "reembolso", "reembolso", "remboursement", "Rückerstattung", "退款", "払い戻し", "rimborso", "iade", "환불", "возврат", "استرداد المبلغ", "rimbursim"],
  unlock: ["unlock", "desbloquear", "desbloquear", "déverrouiller", "entsperren", "解锁", "ロック解除", "sblocca", "kilidi aç", "잠금 해제", "разблокировать", "فتح القفل", "shkyç"],
  lock: ["lock", "bloquear", "bloquear", "verrouiller", "sperren", "锁定", "ロック", "blocca", "kilitle", "잠그기", "заблокировать", "قفل", "kyç"],
  backup: ["backup", "copia de seguridad", "backup", "sauvegarde", "Backup", "备份", "バックアップ", "backup", "yedek", "백업", "резервная копия", "نسخة احتياطية", "kopje rezervë"],
  restore: ["restore", "restaurar", "restaurar", "restaurer", "wiederherstellen", "恢复", "復元", "ripristina", "geri yükle", "복원", "восстановить", "استعادة", "rikthe"],
  invoice: ["invoice", "factura", "fatura", "facture", "Rechnung", "发票", "請求書", "fattura", "fatura", "청구서", "счёт", "فاتورة", "faturë"],
  point_of_sale: ["point of sale", "punto de venta", "ponto de venda", "point de vente", "Kasse", "销售点", "POS", "punto vendita", "satış noktası", "POS", "касса", "نقطة البيع", "pika e shitjes"],
  payment_request: ["payment request", "solicitud de pago", "solicitação de pagamento", "demande de paiement", "Zahlungsanforderung", "付款请求", "支払いリクエスト", "richiesta di pagamento", "ödeme talebi", "결제 요청", "запрос на оплату", "طلب دفع", "kërkesë pagese"],
  qr_code: ["QR code", "código QR", "código QR", "code QR", "QR-Code", "二维码", "QRコード", "codice QR", "QR kodu", "QR 코드", "QR-код", "رمز QR", "kod QR"],
  copy: ["copy", "copiar", "copiar", "copier", "kopieren", "复制", "コピー", "copia", "kopyala", "복사", "копировать", "نسخ", "kopjo"],
  paste: ["paste", "pegar", "colar", "coller", "einfügen", "粘贴", "貼り付け", "incolla", "yapıştır", "붙여넣기", "вставить", "لصق", "ngjit"],
  scan: ["scan", "escanear", "escanear", "scanner", "scannen", "扫描", "スキャン", "scansiona", "tara", "스캔", "сканировать", "مسح", "skano"],
  cancel: ["cancel", "cancelar", "cancelar", "annuler", "abbrechen", "取消", "キャンセル", "annulla", "iptal", "취소", "отмена", "إلغاء", "anulo"],
  confirm: ["confirm", "confirmar", "confirmar", "confirmer", "bestätigen", "确认", "確認", "conferma", "onayla", "확인", "подтвердить", "تأكيد", "konfirmo"],
  continue: ["continue", "continuar", "continuar", "continuer", "weiter", "继续", "続ける", "continua", "devam", "계속", "продолжить", "متابعة", "vazhdo"],
  back: ["back", "atrás", "voltar", "retour", "zurück", "返回", "戻る", "indietro", "geri", "뒤로", "назад", "رجوع", "prapa"],
  settings: ["settings", "configuración", "configurações", "paramètres", "Einstellungen", "设置", "設定", "impostazioni", "ayarlar", "설정", "настройки", "الإعدادات", "cilësimet"],
  language: ["language", "idioma", "idioma", "langue", "Sprache", "语言", "言語", "lingua", "dil", "언어", "язык", "اللغة", "gjuha"],
  history: ["history", "historial", "histórico", "historique", "Verlauf", "历史记录", "履歴", "cronologia", "geçmiş", "내역", "история", "السجل", "historiku"],
  status: ["status", "estado", "status", "statut", "Status", "状态", "ステータス", "stato", "durum", "상태", "статус", "الحالة", "statusi"],
  expired: ["expired", "vencido", "expirado", "expiré", "abgelaufen", "已过期", "期限切れ", "scaduto", "süresi doldu", "만료됨", "истёк", "منتهي الصلاحية", "skaduar"],
  paid: ["paid", "pagado", "pago", "payé", "bezahlt", "已支付", "支払い済み", "pagato", "ödendi", "결제 완료", "оплачено", "مدفوع", "paguar"],
  unpaid: ["unpaid", "sin pagar", "não pago", "impayé", "unbezahlt", "未支付", "未払い", "non pagato", "ödenmedi", "미결제", "не оплачено", "غير مدفوع", "pa paguar"],
  underpaid: ["underpaid", "pago insuficiente", "pagamento a menos", "paiement insuffisant", "zu wenig bezahlt", "少付", "支払い不足", "pagamento insufficiente", "eksik ödendi", "부족 결제", "оплачено не полностью", "مدفوع بأقل من المطلوب", "paguar më pak"],
  overpaid: ["overpaid", "pago de más", "pagamento a mais", "paiement excédentaire", "zu viel bezahlt", "多付", "支払い超過", "pagamento in eccesso", "fazla ödendi", "초과 결제", "оплачено с избытком", "مدفوع بأكثر من المطلوب", "paguar më shumë"],
  receipt: ["receipt", "recibo", "recibo", "reçu", "Beleg", "收据", "レシート", "ricevuta", "makbuz", "영수증", "чек", "إيصال", "dëftesë"],
  note: ["note", "nota", "nota", "note", "Notiz", "备注", "メモ", "nota", "not", "메모", "примечание", "ملاحظة", "shënim"],
  total: ["total", "total", "total", "total", "Gesamt", "总计", "合計", "totale", "toplam", "합계", "итого", "الإجمالي", "totali"],
  network: ["network", "red", "rede", "réseau", "Netzwerk", "网络", "ネットワーク", "rete", "ağ", "네트워크", "сеть", "الشبكة", "rrjeti"],
  syncing: ["syncing", "sincronizando", "sincronizando", "synchronisation en cours", "wird synchronisiert", "同步中", "同期中", "sincronizzazione in corso", "senkronize ediliyor", "동기화 중", "синхронизация", "جارٍ المزامنة", "po sinkronizohet"],
  offline: ["offline", "sin conexión", "offline", "hors ligne", "offline", "离线", "オフライン", "offline", "çevrimdışı", "오프라인", "офлайн", "غير متصل", "jashtë linje"],
  connection: ["connection", "conexión", "conexão", "connexion", "Verbindung", "连接", "接続", "connessione", "bağlantı", "연결", "соединение", "الاتصال", "lidhja"],
  sign_in: ["sign in", "iniciar sesión", "entrar", "se connecter", "anmelden", "登录", "ログイン", "accedi", "giriş yap", "로그인", "войти", "تسجيل الدخول", "hyr"],
  access_token: ["access token", "token de acceso", "token de acesso", "jeton d’accès", "Zugriffstoken", "访问令牌", "アクセストークン", "token di accesso", "erişim belirteci", "액세스 토큰", "токен доступа", "رمز الوصول", "token qasjeje"],
  warning: ["warning", "advertencia", "aviso", "avertissement", "Warnung", "警告", "警告", "avviso", "uyarı", "경고", "предупреждение", "تحذير", "paralajmërim"],
  error: ["error", "error", "erro", "erreur", "Fehler", "错误", "エラー", "errore", "hata", "오류", "ошибка", "خطأ", "gabim"],
  try_again: ["try again", "intentar de nuevo", "tentar novamente", "réessayer", "erneut versuchen", "重试", "再試行", "riprova", "tekrar dene", "다시 시도", "повторить", "إعادة المحاولة", "provo përsëri"],
  change: ["change", "cambio", "troco", "monnaie rendue", "Wechselgeld", "找零", "おつり", "resto", "para üstü", "잔돈", "сдача", "الباقي", "kusuri"],
  coin: ["coin", "moneda", "moeda", "pièce", "Münze", "币", "コイン", "moneta", "coin", "코인", "монета", "عملة", "monedhë"],
  block_explorer: ["block explorer", "explorador de bloques", "explorador de blocos", "explorateur de blocs", "Block-Explorer", "区块浏览器", "ブロックエクスプローラー", "block explorer", "blok gezgini", "블록 탐색기", "обозреватель блоков", "مستكشف الكتل", "eksploruesi i blloqeve"],
  transaction_id: ["transaction ID", "ID de transacción", "ID da transação", "ID de transaction", "Transaktions-ID", "交易 ID", "トランザクションID", "ID transazione", "işlem kimliği", "거래 ID", "ID транзакции", "معرّف المعاملة", "ID e transaksionit"],
  security: ["security", "seguridad", "segurança", "sécurité", "Sicherheit", "安全", "セキュリティ", "sicurezza", "güvenlik", "보안", "безопасность", "الأمان", "siguria"],
  unconfirmed: ["unconfirmed", "sin confirmar", "não confirmado", "non confirmé", "unbestätigt", "未确认", "未承認", "non confermato", "onaylanmamış", "미확인", "не подтверждено", "غير مؤكد", "i pakonfirmuar"],
} as const satisfies Record<string, Row>;

export type GlossaryTerm = keyof typeof ROWS;

/** Every term in every language: `GLOSSARY.fee["de"]` is "Gebühr". */
export const GLOSSARY: Readonly<Record<GlossaryTerm, Readonly<Record<Locale, string>>>> = Object.fromEntries(
  (Object.entries(ROWS) as [GlossaryTerm, Row][]).map(([term, row]) => [term, Object.fromEntries(LOCALES.map((l, i) => [l, row[i]]))]),
) as Record<GlossaryTerm, Record<Locale, string>>;

export function glossaryTerm(term: GlossaryTerm, locale: Locale): string {
  return GLOSSARY[term][locale];
}
