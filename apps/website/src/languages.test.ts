// The honesty, claims and facts rules of the site, run on every language's pages as a reader sees them
// (honesty.test.ts and claims.test.ts do the English ones). Each language has its own forms of what the
// site never says: no legal hedge or roadmap tone, no marketing superlative, no other cryptocurrency, and
// "final" only to deny it. The lists are written from each language's usual wording, so they catch the
// plain renderings of the English phrases; Codex checks the safety-critical sentences separately
// (docs/TRANSLATING.md, "Check record").
import { LOCALES, type Locale } from "@ltr/ui-kit";
import { describe, expect, it } from "vitest";
import { en } from "./i18n/en";
import { CATALOGUES } from "./i18n/catalogues";
import { plainText } from "./i18n/rich";
import { allPageTexts, allSiteTexts, pageText } from "./render.test-helpers";
import { ROUTES } from "./routes";

const LANGUAGES = LOCALES.filter((l): l is Exclude<Locale, "en"> => l !== "en");

// The names of other cryptocurrencies, stored encoded (base64 of each pattern) so the plain names appear
// nowhere in the site's own source. "all" is every language's Latin names; the others are the language's
// own script or spelling.
const OTHER_COINS_BY_LANGUAGE: Readonly<Record<string, readonly string[]>> = {
  "all": [
    "Yml0Y29pbg==",
    "c2F0b3NoaQ==",
    "bmFrYW1vdG8=",
    "ZXRoZXJldW0=",
    "bGl0ZWNvaW4=",
    "bW9uZXJv",
    "emNhc2g=",
    "ZG9nZWNvaW4=",
    "XGJCVENcYg==",
    "XGJFVEhcYg==",
    "XGJYTVJcYg==",
    "XGJMVENcYg==",
    "c29sYW5h",
    "cmlwcGxl",
    "dGV0aGVy",
    "Y2FyZGFubw==",
    "cG9sa2Fkb3Q=",
    "YmluYW5jZQ==",
  ],
  "zh-CN": [
    "5q+U54m55biB",
    "5Lit5pys6IGq",
    "5Lul5aSq5Z2K",
    "5Lul5aSq5biB",
    "6I6x54m55biB",
    "6Zeo572X5biB",
    "54uX54uX5biB",
    "6Zu25biB",
    "5biB5a6J",
    "55Ge5rOi",
    "5rOw6L6+5biB",
    "57Si5ouJ57qz",
  ],
  "ja": [
    "44OT44OD44OI44Kz44Kk44Oz",
    "44K144OI44K3",
    "44OK44Kr44Oi44OI",
    "44Kk44O844K144Oq44Ki44Og",
    "44Op44Kk44OI44Kz44Kk44Oz",
    "44Oi44ON44Ot",
    "44OJ44O844K444Kz44Kk44Oz",
    "44K444O844Kt44Oj44OD44K344Ol",
    "44Oq44OD44OX44Or",
    "44OG44K244O8",
    "44K944Op44OK",
    "44OQ44Kk44OK44Oz44K5",
    "44OT44OD44OI44Kz",
  ],
  "ko": [
    "67mE7Yq47L2U7J24",
    "7IKs7Yag7Iuc",
    "64KY7Lm066qo7Yag",
    "7J20642U66as7JuA",
    "65287J207Yq47L2U7J24",
    "66qo64Sk66Gc",
    "64+E7KeA7L2U7J24",
    "7KCc7Yq47LqQ7Iuc",
    "66as7ZSM",
    "7YWM642U",
    "7IaU652864KY",
    "67CU7J2064K47Iqk",
  ],
  "ru": [
    "0LHQuNGC0LrQvtC40L0=",
    "0LHQuNGC0LrQvtC50L0=",
    "0YHQsNGC0L7RiNC4",
    "0L3QsNC60LDQvNC+0YLQvg==",
    "0Y3RhNC40YDQuNGD0Lw=",
    "0Y3RgtC10YDQuNGD0Lw=",
    "0LvQsNC50YLQutC+0LjQvQ==",
    "0LzQvtC90LXRgNC+",
    "0LTQvtCz0LjQutC+0LjQvQ==",
    "0LTQvtC00LbQutC+0LjQvQ==",
    "0LfQuNC60Y3RiA==",
    "0YDQuNC/0Ls=",
    "0YLQtdC30LXRgA==",
    "0YHQvtC70LDQvdCw",
    "0LHQuNC90LDQvdGB",
  ],
  "ar": [
    "2KjZitiq2YPZiNmK2YY=",
    "2KjYqtmD2YjZitmG",
    "2LPYp9iq2YjYtNmK",
    "2YbYp9mD2KfZhdmI2KrZiA==",
    "2KXZitir2LHZitmI2YU=",
    "2KXYq9mK2LHZitmI2YU=",
    "2KfZitir2YrYsdmK2YjZhQ==",
    "2KXZitir2YrYsdmK2YjZhQ==",
    "2YTYp9mK2KrZg9mI2YrZhg==",
    "2YXZiNmG2YrYsdmI",
    "2K/ZiNis2YPZiNmK2YY=",
    "2K/ZiNisINmD2YjZitmG",
    "2LHZitio2YQ=",
    "2KrZitiw2LE=",
    "2LPZiNmE2KfZhtin",
    "2KjZitmG2KfZhtiz",
  ],
  "sq": [
    "Yml0a29pbg==",
    "ZXRlcmV1bQ==",
    "ZXRoZXJpdW0=",
    "bGl0ZWtvaW4=",
    "ZG9nZWtvaW4=",
  ],
  "es": [
    "Yml0Y8OzaW4=",
    "ZXTDqXJlbw==",
  ],
  "pt-BR": [
  ],
  "fr": [
  ],
  "de": [
  ],
  "it": [
  ],
  "tr": [
    "Yml0a29pbg==",
    "ZXRoZXJ5dW0=",
    "ZXRoZXJldW0=",
  ],
};

const coinPatterns = (locale: Locale): RegExp[] =>
  [...(OTHER_COINS_BY_LANGUAGE.all ?? []), ...(OTHER_COINS_BY_LANGUAGE[locale] ?? [])].map((b64) => new RegExp(Buffer.from(b64, "base64").toString("utf8"), "iu"));

/** What no page says, by language: legal hedges and roadmap tone, dead addresses' words, and the marketing
 * and "proof" words the English site refuses (honesty.test.ts: NEVER_SHOWN, BANNED). Regular expression
 * sources, case-insensitive. */
const NEVER: Readonly<Record<Exclude<Locale, "en">, readonly string[]>> = {
  es: [
    "asesoramiento financiero|consejo financiero|asesoría financiera", "no es una oferta", "decisiones abiertas", "en curso|en progreso",
    "aún no (se ha )?(lanzad|publicad)|todavía no (se ha )?(lanzad|publicad)", "no hace (ninguna )?predicci", "no da (ningún )?precio", "no es un plan",
    "un borrador no es una regla", "sin decidir|por decidir",
    "a prueba de (ataques )?cuántic|cuántico-seguro|seguro (contra|frente a) (lo )?cuántic", "inhackeable|imposible de hackear|inviolable", "garantizad[oa]s?",
    "capitalización (de mercado|bursátil)", "a la luna", "revolucionari[oa]", "(nuestros )?(usuarios|clientes) (confían|aman)", "alianza estratégica|asociad[oa] con",
    "demostrado matemáticamente|matemáticamente (demostrad|seguro|garantizad)", "(nivel|grado) (bancario|militar)", "a prueba de futuro", "resistente a (los )?ASIC",
    "prelanzamiento|pre-lanzamiento", "marcador de posición", "\\bdemo\\b",
  ],
  "pt-BR": [
    "aconselhamento financeiro|conselho financeiro|consultoria financeira", "não é uma oferta", "decisões (em aberto|abertas)", "em andamento|em progresso",
    "ainda não (foi )?(lançad|publicad)", "não faz (nenhuma )?previs", "não dá (nenhum )?preço", "não é um plano", "um rascunho não é uma regra", "indeciso|a decidir",
    "à prova de (ataques )?quântic|quântico-seguro|seguro contra quântic", "inhackeável|impossível de hackear|inviolável", "garantid[oa]s?",
    "capitalização de mercado", "para a lua", "revolucionári[oa]", "(nossos )?(usuários|clientes) (confiam|amam)", "parceria",
    "comprovado (pela|por) matemática|matematicamente (comprovad|seguro|garantid)", "(nível|grau) (bancário|militar)", "à prova de futuro", "resistente a ASIC",
    "pré-lançamento", "marcador de posição|espaço reservado", "\\bdemo\\b",
  ],
  fr: [
    "conseils? financiers?", "n[’']est pas une offre", "décisions ouvertes", "en cours de (développement|construction|préparation)",
    "pas encore (publié|sorti|lancé)", "ne fait aucune (prévision|prédiction)", "ne donne aucun prix", "n[’']est pas un plan", "un brouillon n[’']est pas une règle", "indécis|pas encore décidé",
    "à l[’']épreuve (des attaques )?quantiques|quantum-safe|inviolable|infaillible", "inpiratable", "\\bgaranti[s]?\\b",
    "capitalisation boursière", "jusqu[’']à la lune|vers la lune", "révolutionnaire", "(nos )?(utilisateurs|clients) (nous font confiance|adorent|aiment)", "partenariat",
    "prouvé(e)? mathématiquement|mathématiquement (prouvé|sûr|garanti)", "(de )?(niveau|qualité|grade) (bancaire|militaire)", "pérenne|à l[’']épreuve du futur", "résistant aux ASIC",
    "pré-lancement", "\\bdemo\\b|démo\\b", "espace réservé|texte provisoire",
  ],
  de: [
    "Finanzberatung|Anlageberatung|Finanzratschlag", "kein Angebot", "offene Entscheidungen", "in Arbeit|in Bearbeitung",
    "noch nicht (veröffentlicht|erschienen)", "macht keine (Vorhersage|Prognose)", "nennt keinen Preis|gibt keinen Preis", "ist kein Plan", "ein Entwurf ist keine Regel", "unentschieden|noch nicht entschieden",
    "quantensicher|quantenfest", "unhackbar|unknackbar|unangreifbar", "\\bgarantiert\\b",
    "Marktkapitalisierung", "zum Mond", "revolutionär", "(unsere )?(Nutzer|Kunden) (vertrauen|lieben)", "Partnerschaft",
    "mathematisch (bewiesen|sicher|garantiert)|beweisbar sicher", "Banken(standard|niveau|qualität)|Militär(qualität|standard|stufe)|militärisch(e|er)? Sicherheit", "zukunftssicher", "ASIC-resistent|ASIC-fest",
    "wertlos", "Vorabversion|nicht geprüft|ungeprüft", "Platzhalter", "\\bDemo\\b",
  ],
  "zh-CN": [
    "投资建议|财务建议|理财建议", "不构成要约|并非要约|不是要约", "未决事项|待定决策", "进行中", "尚未发布|还未发布", "不作.{0,2}预测|不做预测|不会预测", "不提供价格|不给出价格|不给价格", "不是计划", "草案不是规则", "尚未决定|未决定",
    "量子安全|防量子|量子级安全|绝对安全", "不可破解|牢不可破|无法被攻破", "绝对保证|百分之百安全|一定安全",
    "市值", "登月|飞向月球", "革命性|颠覆性", "用户信赖|用户喜爱|客户信赖", "合作伙伴|战略合作",
    "数学上(已)?证明|可证明安全|数学保证", "银行级|军事级|军用级", "面向未来|永不过时", "抗 ?ASIC",
    "预发布", "占位符|演示", "demo",
  ],
  ja: [
    "投資助言|投資アドバイス|金融アドバイス", "勧誘ではありません|申し出ではありません", "未決定事項", "進行中", "まだリリースされていません|未リリース", "予測は(しません|行いません)", "価格は(示しません|提示しません)", "計画ではありません", "草案はルールではありません", "未定",
    "量子安全|量子コンピュータに安全", "ハッキング不可能|破られない|絶対に破れ", "保証されて|保証します|確実に安全",
    "時価総額", "月まで|ムーン", "革命的|画期的", "ユーザーに信頼|お客様に愛", "提携|パートナーシップ",
    "数学的に証明|証明可能な安全|数学的に安全", "銀行レベル|軍事レベル|軍用グレード|銀行級", "将来性|未来保証|将来にわたって安全", "ASIC耐性|ASICに耐",
    "プレリリース", "プレースホルダー|デモ", "demo",
  ],
  it: [
    "consulenza finanziaria|consigli? finanziari", "non è un[’']offerta", "decisioni aperte", "in fase di sviluppo|in costruzione|in lavorazione", "non ancora (rilasciat|pubblicat)", "non fa (alcuna )?previsioni", "non dà (alcun )?prezzo", "non è un piano", "una bozza non è una regola", "indeciso|da decidere",
    "a prova di quantistic|quantum-safe|sicuro dal quantistic", "inattaccabile|inviolabile|impossibile da hackerare", "garantit[oaie]\\b",
    "capitalizzazione di mercato", "verso la luna|sulla luna", "rivoluzionari[oa]", "(utenti|clienti) (si fidano|amano)", "partnership",
    "dimostrat\\w+ matematicamente|matematicamente (dimostrat|sicur|garantit)|dimostrabilmente sicur", "(livello|grado) (bancario|militare)", "a prova di futuro", "resistente agli ASIC",
    "pre-lancio", "segnaposto", "\\bdemo\\b",
  ],
  tr: [
    "yatırım tavsiyesi|finansal tavsiye|finansal danışmanlık", "teklif değildir", "açık kararlar", "devam ediyor", "henüz (yayınlanmadı|yayımlanmadı)", "tahmin yapmaz", "fiyat vermez", "bir plan değildir", "taslak bir kural değildir", "karara bağlanmamış|henüz karar verilmemiş",
    "kuantum güvenli|kuantum-güvenli|kuantuma karşı güvenli|kuantum geçirmez", "hacklenemez|kırılamaz|aşılamaz", "garanti edilmiş|garantilidir|garanti eder",
    "piyasa değeri|piyasa kapitalizasyonu", "aya (gidiyor|doğru)", "devrim(sel| niteliğinde| yaratan)", "kullanıcılar(ımız)? (güveniyor|seviyor)", "ortaklık",
    "matematiksel olarak (kanıtlanmış|güvenli|garanti)|kanıtlanabilir (şekilde )?güvenli", "banka seviyesinde|askeri (seviye|düzey|sınıf)", "geleceğe dayanıklı|geleceğe hazır", "ASIC dirençli",
    "ön sürüm", "yer tutucu", "\\bdemo\\b",
  ],
  ko: [
    "투자 조언|재정 조언|금융 자문|투자 권유", "제안이 아닙니다|권유가 아닙니다", "미결정 사항", "개발 중|준비 중", "아직 (출시되지|공개되지)", "예측하지 않", "가격을 제시하지", "계획이 아닙니다", "초안은 규칙이 아닙니다", "미정",
    "양자 안전|양자 방어|양자 보안 완벽", "해킹 불가능|해킹할 수 없|뚫을 수 없", "보장됩니다|보장합니다|보장된",
    "시가총액", "달까지", "혁명적|획기적", "사용자가 신뢰|고객이 신뢰", "파트너십|제휴",
    "수학적으로 (증명|보장|안전)|증명 가능하게 안전", "은행 수준|은행급|군사 등급|군사급", "미래 대비|미래 보장", "ASIC 저항|ASIC 내성",
    "출시 전", "자리 표시자|데모", "demo",
  ],
  ru: [
    "финансов\\w+ (рекомендац|совет)|инвестиционн\\w+ совет", "не является (предложением|офертой)", "открытые решения|нерешённые вопросы", "в процессе разработки|ещё в разработке|находится в разработке", "ещё не (выпущен|опубликован)", "не делает (никаких )?прогноз", "не называет цену|не даёт цену", "не является планом", "черновик не является правилом", "не решено|не принято решени",
    "квантово-?безопасн|безопасн\\w* (против|для) квантов|защищ\\w+ от квант", "невзламываем|нерушим|неуязвим", "гарантирован\\w*|гарантирует",
    "рыночная капитализация|капитализация", "на луну|до луны", "революционн", "(пользователи|клиенты) (доверяют|любят)", "партн[её]рств",
    "математически (доказан|безопасн|гарантирован)|доказуемо безопасн", "банковск\\w+ (уровн|класс)|военн\\w+ (уровн|класс)", "защищённ\\w+ на будущее|на века", "устойчив\\w* к ASIC",
    "предварительн\\w+ релиз", "заглушка|демо\\b|demo", "плейсхолдер",
  ],
  ar: [
    "نصيحة مالية|نصائح مالية|استشارة مالية|مشورة مالية", "ليس عرضا|ليس عرضاً", "قرارات مفتوحة|قرارات معلقة", "قيد التنفيذ|قيد التطوير", "لم (يصدر|يُصدر) بعد", "لا يقدم أي توقع|لا يتنبأ", "لا يعطي سعرا|لا يحدد سعراً|لا يحدد سعرا", "ليس خطة", "المسودة ليست قاعدة", "لم يُحسم|لم يتقرر",
    "آمن ضد الكم|آمن كمياً|آمن من الحوسبة الكمية|مضاد للكم", "غير قابل للاختراق|لا يمكن اختراقه", "مضمون|نضمن|يضمن",
    "القيمة السوقية|رسملة السوق", "إلى القمر", "ثوري|ثورية", "يثق بنا|يثق المستخدمون", "شراكة",
    "مثبت رياضياً|آمن رياضياً|مضمون رياضياً|أثبتت الرياضيات", "بمستوى (بنكي|مصرفي|عسكري)|مستوى عسكري|مستوى مصرفي", "مقاوم للمستقبل|مضمون للمستقبل", "مقاوم لـ ?ASIC|مقاوم لأجهزة ASIC",
    "قبل الإطلاق", "عنصر نائب|عرض تجريبي|demo",
  ],
  sq: [
    "këshillë financiare|këshilla financiare", "nuk është ofertë", "vendime të hapura", "në proces|në zhvillim", "ende nuk është (publikuar|lëshuar)", "nuk bën parashikim", "nuk jep çmim", "nuk është plan", "një draft nuk është rregull", "i pavendosur",
    "i sigurt nga kuantik|i sigurt ndaj kuantik|e sigurt kundër kuantik", "i pathyeshëm|i paprekshëm", "i garantuar|e garantuar|garanton",
    "kapitalizimi i tregut", "në hënë", "revolucionar", "përdoruesit (besojnë|duan)", "partneritet",
    "i provuar matematikisht|matematikisht (i sigurt|e garantuar)|dëshmuar matematikisht", "nivel bankar|nivel ushtarak|klasë ushtarake", "i sigurt për të ardhmen", "rezistent ndaj ASIC",
    "para lëshimit", "\\bdemo\\b", "vendmbajtës",
  ],
};

/** "Final" in each language (and its stems), which a page may say only to deny it ("never calls a payment final"). */
const FINAL: Readonly<Record<Exclude<Locale, "en">, { word: string; never: string }>> = {
  es: { word: "definitiv", never: "nunca|jamás|no " },
  "pt-BR": { word: "definitiv", never: "nunca|jamais|não " },
  fr: { word: "définitif|définitive", never: "jamais|ne |pas " },
  de: { word: "endgültig", never: "nie|nicht|kein" },
  "zh-CN": { word: "最终", never: "从不|绝不|不会|不" },
  // 最終チェック is "the last check" (the status page's captions), not finality.
  ja: { word: "最終(?!チェック)|確定済み|ファイナル", never: "ありません|ません|決して|ない" },
  it: { word: "definitiv", never: "mai|non " },
  tr: { word: "kesin|nihai", never: "asla|hiçbir|değil|etmez" },
  ko: { word: "최종|확정", never: "않|절대|아닙|없" },
  ru: { word: "окончательн", never: "никогда|не |ни " },
  ar: { word: "نهائي|نهائية", never: "لا |لن |ليس|أبدا|أبداً" },
  sq: { word: "përfundimtar|përfundim", never: "kurrë|nuk |asnjë" },
};

describe.each(LANGUAGES)("%s: what the pages never say", (locale) => {
  const pages = allSiteTexts(locale);
  const catalogue = CATALOGUES[locale];

  it("has a catalogue with the site's text", () => {
    expect(Object.keys(catalogue).length, locale).toBeGreaterThan(300);
  });

  it("names no other cryptocurrency, in a page or in the catalogue, except Bitcoin where a swap is described", () => {
    const patterns = coinPatterns(locale);
    expect(patterns.length).toBeGreaterThanOrEqual(10);
    // Bitcoin is the one coin name the pages use, and only where a swap is described: the swaps section of
    // Wallets, the FAQ's answer on where LTR comes from, and those entries of the catalogue. It is written in
    // Latin letters in every language: its own-script spellings (patterns of the language) stay refused.
    const swapName = coinPatterns("en")[0] as RegExp;
    const strict = patterns.filter((re) => re.source !== swapName.source);
    const swapPages = ["/wallets", "/faq"];
    const swapKeys = ["wallets.swaps.p1", "faq.ltr.a"];
    const inPages = pages
      .filter((p) => strict.some((re) => re.test(p.text)) || (!swapPages.includes(p.path) && swapName.test(p.text)))
      .map((p) => p.path);
    expect(inPages).toEqual([]);
    const inCatalogue = Object.entries(catalogue)
      .filter(([k, v]) => strict.some((re) => re.test(v)) || (!swapKeys.includes(k) && swapName.test(v)))
      .map(([k]) => k);
    expect(inCatalogue).toEqual([]);
    // The swap entries do name it, as written.
    for (const k of swapKeys) expect(catalogue[k], `${locale} ${k}`).toContain("Bitcoin");
    // The check itself works: it finds a name written in this language's own script.
    const sample = Buffer.from(OTHER_COINS_BY_LANGUAGE.all?.[0] ?? "", "base64").toString("utf8");
    expect(patterns.some((re) => re.test(sample))).toBe(true);
  });

  it("carries no legal hedge, roadmap tone, marketing superlative, proof claim or placeholder wording", () => {
    const bad: string[] = [];
    for (const source of NEVER[locale]) {
      const re = new RegExp(source, "iu");
      for (const p of pages) if (re.test(p.text)) bad.push(`${p.path}: ${source} ("${p.text.match(re)?.[0]}")`);
    }
    expect(bad).toEqual([]);
    expect(NEVER[locale].length).toBeGreaterThanOrEqual(20);
  });

  it('says "final" only to deny it', () => {
    const { word, never } = FINAL[locale];
    const bad: string[] = [];
    for (const p of pages) {
      for (const m of p.text.matchAll(new RegExp(word, "giu"))) {
        const around = p.text.slice(Math.max(0, (m.index ?? 0) - 60), (m.index ?? 0) + 40);
        if (!new RegExp(never, "iu").test(around)) bad.push(`${p.path}: …${around}…`);
      }
    }
    expect(bad).toEqual([]);
  });

  it("writes every number with Latin digits, and leaves no key, placeholder or markup in the text", () => {
    const bad: string[] = [];
    for (const p of pages) {
      if (/[٠-٩۰-۹０-９]/u.test(p.text)) bad.push(`${p.path}: non-Latin digits`);
      if (/\{[a-zA-Z]+\}/.test(p.text)) bad.push(`${p.path}: a placeholder is left`);
      if (/\*\*|\]\(|`/.test(p.text)) bad.push(`${p.path}: markup is left`);
      const key = p.text.match(/\b[a-z][a-z0-9-]*(\.[a-z0-9_-]+){1,3}\b(?!\.[a-z])/g)?.find((k) => k in en);
      if (key) bad.push(`${p.path}: the key ${key} is shown`);
    }
    expect(bad).toEqual([]);
  });

  it("keeps the name Lataris, the heading and the title of every page", () => {
    for (const r of ROUTES) {
      const text = pages.find((p) => p.path === r.path)?.text ?? "";
      expect(text, r.path).toContain("Lataris");
      expect(text, r.path).toContain(catalogue[`route.${r.path === "/" ? "home" : r.path.slice(1)}.h1`] ?? "?");
    }
  });
});

/** Sentences the English tests pin (honesty.test.ts, claims.test.ts, facts.test.ts), by a fragment of each:
 * their translations must stand on exactly the pages where the English stands. */
const PINNED = [
  "The main network started at",
  "Measured on one machine",
  "not as figures for any other",
  "designed to resist known quantum attacks on signatures",
  "This website sets no cookies and has no analytics.",
  "It keeps no logs of those requests.",
  "keeps a count of claims for each address and each client network",
  "height 0 is the genesis block, which pays nothing",
  "except two small crates: one Windows-only crate that calls the operating system",
  "Every rule of sections 3–6 also has test vectors",
  "The Lataris desktop app runs a node and a wallet on your computer.",
  "It never calls a payment final",
  "never calls a payment final",
];

describe("pinned sentences stand where they stand in English", () => {
  const english = allPageTexts("en");
  for (const fragment of PINNED) {
    const keys = Object.keys(en).filter((k) => plainText((en as Record<string, string>)[k] ?? "").includes(fragment));
    it(`"${fragment.slice(0, 50)}": ${keys.length} key(s)`, () => {
      expect(keys.length, fragment).toBeGreaterThan(0);
      const where = (locale: Locale, text: string) => allPageTexts(locale).filter((p) => p.text.includes(text)).map((p) => p.path).sort();
      for (const k of keys) {
        // The longest stretch of the text between its {placeholders}: what the pages print unchanged.
        const stretch = (t: string) => t.split(/\{\w+\}/).sort((a, b) => b.length - a.length)[0]?.replace(/\s+/g, " ").trim() ?? "";
        const source = stretch(plainText((en as Record<string, string>)[k] ?? ""));
        const expected = english.filter((p) => p.text.includes(source)).map((p) => p.path).sort();
        for (const locale of LANGUAGES) {
          const translated = stretch(plainText(CATALOGUES[locale][k] ?? ""));
          expect(translated.length, `${locale} ${k}`).toBeGreaterThan(0);
          expect(where(locale, translated), `${locale} ${k}`).toEqual(expected);
        }
      }
    });
  }
});

describe("the pages' text is the text of the language", () => {
  it("every language's rendered pages differ from English (nothing falls back to English)", () => {
    const english = new Map(allPageTexts("en").map((p) => [p.path, p.text]));
    for (const locale of LANGUAGES) {
      for (const p of allPageTexts(locale)) expect(p.text, `${locale} ${p.path}`).not.toBe(english.get(p.path));
    }
  });
  it("one language's pageText helper reads its own catalogue", () => {
    expect(pageText("/why", "de")).toContain(CATALOGUES.de["why.lede"] ?? "?");
  });
});
