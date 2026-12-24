//! What a customer reads when a link leads to no payment request, for the reasons an honest one may
//! meet: its reference already has a request with another amount or text (409), it has expired
//! (410), or no payment can be taken right now (503, 429). The pay page is not shown then, so these
//! words are here and not in its catalogue (`apps/pay-page/src/i18n`): the same thirteen languages
//! and terms (docs/TRANSLATING.md, "The pay page"), in the language the customer's browser asks for.

use axum::http::StatusCode;

/// Why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// The link's reference has a payment request with another amount or text.
    OtherTerms,
    /// The link's time is over.
    Expired,
    /// No payment can be taken now: the wallet, its node, or the limit of open requests.
    Unavailable,
    /// Too many requests, or too many new payment requests, this minute.
    TooMany,
}

impl Refused {
    /// The answer's status.
    pub(super) fn status(self) -> StatusCode {
        match self {
            Self::OtherTerms => StatusCode::CONFLICT,
            Self::Expired => StatusCode::GONE,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::TooMany => StatusCode::TOO_MANY_REQUESTS,
        }
    }
}

/// The words of these pages in one language.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Words {
    /// The language's tag, for the page's `lang`.
    pub(super) lang: &'static str,
    /// The heading for a link that will not work, however often it is tried.
    cannot_be_used: &'static str,
    /// The heading for one that may work later.
    try_later: &'static str,
    other_terms: &'static str,
    expired: &'static str,
    unavailable: &'static str,
    too_many: &'static str,
}

impl Words {
    /// The direction of the language's script.
    pub(super) fn dir(&self) -> &'static str {
        if self.lang == "ar" { "rtl" } else { "ltr" }
    }

    /// The page's heading, and what happened and what to do.
    pub(super) fn of(&self, why: Refused) -> (&'static str, &'static str) {
        match why {
            Refused::OtherTerms => (self.cannot_be_used, self.other_terms),
            Refused::Expired => (self.cannot_be_used, self.expired),
            Refused::Unavailable => (self.try_later, self.unavailable),
            Refused::TooMany => (self.try_later, self.too_many),
        }
    }
}

const ENGLISH: Words = Words {
    lang: "en",
    cannot_be_used: super::CANNOT_BE_USED,
    try_later: super::TRY_LATER,
    other_terms: "This order already has a payment request with other details. Ask the shop for a link with a new reference.",
    expired: "This payment link has expired. Ask the shop for a new one.",
    unavailable: "Payments cannot be taken right now. Please try again later.",
    too_many: "Too many requests are being made right now. Please try again in a minute.",
};

const OTHERS: [Words; 12] = [
    Words {
        lang: "es",
        cannot_be_used: "Este enlace de pago no se puede usar",
        try_later: "Inténtalo de nuevo más tarde",
        other_terms: "Este pedido ya tiene una solicitud de pago con otros datos. Pide a la tienda un enlace con una referencia nueva.",
        expired: "Este enlace de pago venció. Pide a la tienda uno nuevo.",
        unavailable: "En este momento no se pueden aceptar pagos. Inténtalo de nuevo más tarde.",
        too_many: "En este momento se están haciendo demasiadas solicitudes. Inténtalo de nuevo en un minuto.",
    },
    Words {
        lang: "pt-BR",
        cannot_be_used: "Este link de pagamento não pode ser usado",
        try_later: "Tente novamente mais tarde",
        other_terms: "Este pedido já tem uma solicitação de pagamento com outros dados. Peça à loja um link com uma nova referência.",
        expired: "Este link de pagamento expirou. Peça um novo à loja.",
        unavailable: "No momento não é possível aceitar pagamentos. Tente novamente mais tarde.",
        too_many: "Há solicitações demais no momento. Tente novamente em um minuto.",
    },
    Words {
        lang: "fr",
        cannot_be_used: "Ce lien de paiement ne peut pas être utilisé",
        try_later: "Veuillez réessayer plus tard",
        other_terms: "Cette commande a déjà une demande de paiement avec d’autres détails. Demandez à la boutique un lien avec une nouvelle référence.",
        expired: "Ce lien de paiement a expiré. Demandez-en un nouveau à la boutique.",
        unavailable: "Les paiements ne peuvent pas être acceptés pour le moment. Veuillez réessayer plus tard.",
        too_many: "Trop de demandes sont envoyées en ce moment. Veuillez réessayer dans une minute.",
    },
    Words {
        lang: "de",
        cannot_be_used: "Dieser Zahlungslink kann nicht verwendet werden",
        try_later: "Bitte versuchen Sie es später noch einmal",
        other_terms: "Für diese Bestellung gibt es bereits eine Zahlungsanforderung mit anderen Angaben. Bitten Sie den Shop um einen Link mit einer neuen Referenz.",
        expired: "Dieser Zahlungslink ist abgelaufen. Bitten Sie den Shop um einen neuen.",
        unavailable: "Zahlungen können gerade nicht angenommen werden. Bitte versuchen Sie es später noch einmal.",
        too_many: "Gerade gehen zu viele Anfragen ein. Bitte versuchen Sie es in einer Minute noch einmal.",
    },
    Words {
        lang: "zh-CN",
        cannot_be_used: "此付款链接无法使用",
        try_later: "请稍后再试",
        other_terms: "此订单已有一个信息不同的付款请求。请向商家索取带有新参考编号的链接。",
        expired: "此付款链接已过期。请向商家索取新的链接。",
        unavailable: "目前无法接受付款。请稍后再试。",
        too_many: "目前请求过多。请在一分钟后再试。",
    },
    Words {
        lang: "ja",
        cannot_be_used: "この支払いリンクは使用できません",
        try_later: "しばらくしてからもう一度お試しください",
        other_terms: "この注文には、内容の異なる支払いリクエストがすでにあります。新しい参照番号の付いたリンクを店舗に依頼してください。",
        expired: "この支払いリンクは期限切れです。新しいリンクを店舗に依頼してください。",
        unavailable: "現在、支払いを受け付けることができません。しばらくしてからもう一度お試しください。",
        too_many: "現在、リクエストが多すぎます。1 分後にもう一度お試しください。",
    },
    Words {
        lang: "it",
        cannot_be_used: "Questo link di pagamento non può essere usato",
        try_later: "Riprova più tardi",
        other_terms: "Questo ordine ha già una richiesta di pagamento con altri dettagli. Chiedi al negozio un link con un nuovo riferimento.",
        expired: "Questo link di pagamento è scaduto. Chiedine uno nuovo al negozio.",
        unavailable: "Al momento non è possibile accettare pagamenti. Riprova più tardi.",
        too_many: "Al momento ci sono troppe richieste. Riprova tra un minuto.",
    },
    Words {
        lang: "tr",
        cannot_be_used: "Bu ödeme bağlantısı kullanılamıyor",
        try_later: "Lütfen daha sonra yeniden deneyin",
        other_terms: "Bu sipariş için zaten farklı ayrıntılar içeren bir ödeme talebi var. Mağazadan yeni bir referans içeren bir bağlantı isteyin.",
        expired: "Bu ödeme bağlantısının süresi doldu. Mağazadan yenisini isteyin.",
        unavailable: "Şu anda ödeme alınamıyor. Lütfen daha sonra yeniden deneyin.",
        too_many: "Şu anda çok fazla istek yapılıyor. Lütfen bir dakika sonra yeniden deneyin.",
    },
    Words {
        lang: "ko",
        cannot_be_used: "이 결제 링크는 사용할 수 없습니다",
        try_later: "나중에 다시 시도하세요",
        other_terms: "이 주문에는 내용이 다른 결제 요청이 이미 있습니다. 상점에 새 참조가 있는 링크를 요청하세요.",
        expired: "이 결제 링크는 만료되었습니다. 상점에 새 링크를 요청하세요.",
        unavailable: "지금은 결제를 받을 수 없습니다. 나중에 다시 시도하세요.",
        too_many: "지금 요청이 너무 많습니다. 1분 후에 다시 시도하세요.",
    },
    Words {
        lang: "ru",
        cannot_be_used: "Эту ссылку на оплату нельзя использовать",
        try_later: "Повторите попытку позже",
        other_terms: "Для этого заказа уже есть запрос на оплату с другими данными. Попросите у магазина ссылку с новым номером заказа.",
        expired: "Срок действия этой ссылки на оплату истёк. Попросите у магазина новую.",
        unavailable: "Сейчас невозможно принять оплату. Повторите попытку позже.",
        too_many: "Сейчас поступает слишком много запросов. Повторите попытку через минуту.",
    },
    Words {
        lang: "ar",
        cannot_be_used: "لا يمكن استخدام رابط الدفع هذا",
        try_later: "يُرجى المحاولة مرة أخرى لاحقًا",
        other_terms: "يوجد بالفعل لطلبية الشراء هذه طلب دفع بتفاصيل أخرى. اطلب من المتجر رابطًا بمرجع جديد.",
        expired: "انتهت صلاحية رابط الدفع هذا. اطلب من المتجر رابطًا جديدًا.",
        unavailable: "لا يمكن استلام الدفعات الآن. يُرجى المحاولة مرة أخرى لاحقًا.",
        too_many: "هناك طلبات كثيرة جدًا الآن. يُرجى المحاولة مرة أخرى بعد دقيقة.",
    },
    Words {
        lang: "sq",
        cannot_be_used: "Kjo lidhje pagese nuk mund të përdoret",
        try_later: "Ju lutemi provoni përsëri më vonë",
        other_terms: "Kjo porosi ka tashmë një kërkesë pagese me të dhëna të tjera. Kërkoni nga dyqani një lidhje me një referencë të re.",
        expired: "Kjo lidhje pagese ka skaduar. Kërkoni një të re nga dyqani.",
        unavailable: "Pagesat nuk mund të pranohen tani. Ju lutemi provoni përsëri më vonë.",
        too_many: "Po bëhen shumë kërkesa tani. Ju lutemi provoni përsëri pas një minute.",
    },
];

/// The words for a browser that sends `accept_language`, chosen as the pay page chooses its
/// language: the first one it asks for that is not English (nearly every browser names English,
/// too), else English.
pub(super) fn in_language(accept_language: Option<&str>) -> &'static Words {
    let mut asked: Vec<(f32, &str)> = accept_language
        .unwrap_or("")
        .split(',')
        .take(32)
        .filter_map(|part| {
            let mut fields = part.split(';').map(str::trim);
            let tag = fields.next().filter(|t| !t.is_empty())?;
            let q = fields
                .find_map(|f| f.strip_prefix("q="))
                .map_or(Some(1.0), |q| q.parse::<f32>().ok())?;
            (q > 0.0).then_some((q, tag))
        })
        .collect();
    // Best first; those that weigh the same keep their order.
    asked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let language = |tag: &str| tag.split('-').next().unwrap_or("").to_ascii_lowercase();
    asked
        .iter()
        .find_map(|(_, tag)| {
            let wanted = language(tag);
            OTHERS.iter().find(|t| language(t.lang) == wanted)
        })
        .unwrap_or(&ENGLISH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_the_first_one_asked_for_that_is_not_english() {
        for (header, lang) in [
            (None, "en"),
            (Some(""), "en"),
            (Some("*"), "en"),
            (Some("en-GB,en;q=0.9"), "en"),
            (Some("de-CH,de;q=0.9,en;q=0.8"), "de"),
            (Some("en-US,en;q=0.9,ar;q=0.8"), "ar"),
            (Some("fr;q=0.5, es;q=0.7"), "es"),
            (Some("fr;q=0, it;q=0.1"), "it"),
            (Some("pt-PT"), "pt-BR"),
            (Some("zh-Hans-CN"), "zh-CN"),
            (Some("SQ"), "sq"),
            (Some("xx, tr;q=0.2"), "tr"),
            (Some("ru;q=NaN, ja;q=x, ko;q=0.3"), "ko"),
            (Some(";;;,,q=1,-"), "en"),
        ] {
            assert_eq!(in_language(header).lang, lang, "{header:?}");
        }
    }

    fn texts(w: &Words) -> [&'static str; 6] {
        [
            w.cannot_be_used,
            w.try_later,
            w.other_terms,
            w.expired,
            w.unavailable,
            w.too_many,
        ]
    }

    #[test]
    fn every_language_says_it_in_its_own_words() {
        let mut langs: Vec<&str> = OTHERS.iter().map(|t| t.lang).collect();
        langs.push(ENGLISH.lang);
        langs.sort_unstable();
        assert_eq!(
            langs,
            [
                "ar", "de", "en", "es", "fr", "it", "ja", "ko", "pt-BR", "ru", "sq", "tr", "zh-CN"
            ]
        );
        for t in &OTHERS {
            assert_eq!(t.dir() == "rtl", t.lang == "ar");
            for (mine, english) in texts(t).into_iter().zip(texts(&ENGLISH)) {
                assert!(!mine.is_empty() && mine != english, "{}: {mine}", t.lang);
                let same = OTHERS.iter().filter(|o| texts(o).contains(&mine));
                assert_eq!(same.count(), 1, "{}: {mine}", t.lang);
            }
        }
    }

    /// The two that end with "Please try again later." say it as their heading does.
    #[test]
    fn a_page_that_says_later_says_it_as_its_heading_does() {
        for t in OTHERS.iter().chain([&ENGLISH]) {
            let (heading, text) = t.of(Refused::Unavailable);
            assert!(text.contains(heading), "{}", t.lang);
        }
    }
}
