//! The emoji that are sequences of characters, from UTS #51 (`emoji-sequences.txt`
//! and `emoji-zwj-sequences.txt` of Unicode 17).

use super::property::binary;

const JOINER: u32 = 0x200D;
/// Asks for the coloured form of the character before it.
const EMOJI_STYLE: u32 = 0xFE0F;
const SKIN_TONES: std::ops::RangeInclusive<u32> = 0x1F3FB..=0x1F3FF;
const REGIONAL_A: u32 = 0x1F1E6;

/// Regions that have a flag.
const FLAGS: &str = "\
AC AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR \
BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CP CQ CR CU CV CW CX CY CZ DE DG DJ DK DM \
DO DZ EA EC EE EG EH ER ES ET EU FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS \
GT GU GW GY HK HM HN HR HT HU IC ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP \
KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT \
MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW \
PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TA TC TD TF \
TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM UN US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT \
ZA ZM ZW";

/// Characters put together with joiners: `+` is a joiner and `*` the emoji style.
/// `0` is an optional skin tone and `1` a required one. `2` is any skin tone and
/// `3` is too, but not the same one twice.
const JOINED: &str = "\
⛓*+💥 ⛹*+♀* ⛹*+♂* ⛹1+♀* ⛹1+♂* ❤*+🔥 ❤*+🩹 🍄+🟫 🍋+🟩 🏃0+♀* \
🏃0+♀*+➡* 🏃0+♂* 🏃0+♂*+➡* 🏃0+➡* 🏄0+♀* 🏄0+♂* 🏊0+♀* 🏊0+♂* 🏋*+♀* \
🏋*+♂* 🏋1+♀* 🏋1+♂* 🏌*+♀* 🏌*+♂* 🏌1+♀* 🏌1+♂* 🏳*+⚧* 🏳*+🌈 🏴+☠* \
🐈+⬛ 🐕+🦺 🐦+⬛ 🐦+🔥 🐻+❄* 👁*+🗨* 👨+❤*+👨 👨+❤*+💋+👨 👨+👦 👨+👦+👦 👨+👧 \
👨+👧+👦 👨+👧+👧 👨+👨+👦 👨+👨+👦+👦 👨+👨+👧 👨+👨+👧+👦 👨+👨+👧+👧 👨+👩+👦 \
👨+👩+👦+👦 👨+👩+👧 👨+👩+👧+👦 👨+👩+👧+👧 👨0+⚕* 👨0+⚖* 👨0+✈* 👨0+🌾 👨0+🍳 \
👨0+🍼 👨0+🎓 👨0+🎤 👨0+🎨 👨0+🏫 👨0+🏭 👨0+💻 👨0+💼 👨0+🔧 👨0+🔬 👨0+🚀 👨0+🚒 \
👨0+🦯 👨0+🦯+➡* 👨0+🦰 👨0+🦱 👨0+🦲 👨0+🦳 👨0+🦼 👨0+🦼+➡* 👨0+🦽 👨0+🦽+➡* \
👨2+❤*+👨2 👨2+❤*+💋+👨2 👨3+🐰+👨3 👨3+🤝+👨3 👨3+🫯+👨3 👩+❤*+👨 👩+❤*+👩 \
👩+❤*+💋+👨 👩+❤*+💋+👩 👩+👦 👩+👦+👦 👩+👧 👩+👧+👦 👩+👧+👧 👩+👩+👦 👩+👩+👦+👦 \
👩+👩+👧 👩+👩+👧+👦 👩+👩+👧+👧 👩0+⚕* 👩0+⚖* 👩0+✈* 👩0+🌾 👩0+🍳 👩0+🍼 👩0+🎓 \
👩0+🎤 👩0+🎨 👩0+🏫 👩0+🏭 👩0+💻 👩0+💼 👩0+🔧 👩0+🔬 👩0+🚀 👩0+🚒 👩0+🦯 \
👩0+🦯+➡* 👩0+🦰 👩0+🦱 👩0+🦲 👩0+🦳 👩0+🦼 👩0+🦼+➡* 👩0+🦽 👩0+🦽+➡* \
👩2+❤*+👨2 👩2+❤*+👩2 👩2+❤*+💋+👨2 👩2+❤*+💋+👩2 👩3+🐰+👩3 👩3+🤝+👨3 \
👩3+🤝+👩3 👩3+🫯+👩3 👮0+♀* 👮0+♂* 👯0+♀* 👯0+♂* 👰0+♀* 👰0+♂* 👱0+♀* \
👱0+♂* 👳0+♀* 👳0+♂* 👷0+♀* 👷0+♂* 💁0+♀* 💁0+♂* 💂0+♀* 💂0+♂* 💆0+♀* \
💆0+♂* 💇0+♀* 💇0+♂* 🕵*+♀* 🕵*+♂* 🕵1+♀* 🕵1+♂* 😮+💨 😵+💫 😶+🌫* 🙂+↔* \
🙂+↕* 🙅0+♀* 🙅0+♂* 🙆0+♀* 🙆0+♂* 🙇0+♀* 🙇0+♂* 🙋0+♀* 🙋0+♂* 🙍0+♀* \
🙍0+♂* 🙎0+♀* 🙎0+♂* 🚣0+♀* 🚣0+♂* 🚴0+♀* 🚴0+♂* 🚵0+♀* 🚵0+♂* 🚶0+♀* \
🚶0+♀*+➡* 🚶0+♂* 🚶0+♂*+➡* 🚶0+➡* 🤦0+♀* 🤦0+♂* 🤵0+♀* 🤵0+♂* 🤷0+♀* \
🤷0+♂* 🤸0+♀* 🤸0+♂* 🤹0+♀* 🤹0+♂* 🤼0+♀* 🤼0+♂* 🤽0+♀* 🤽0+♂* 🤾0+♀* \
🤾0+♂* 🦸0+♀* 🦸0+♂* 🦹0+♀* 🦹0+♂* 🧍0+♀* 🧍0+♂* 🧎0+♀* 🧎0+♀*+➡* \
🧎0+♂* 🧎0+♂*+➡* 🧎0+➡* 🧏0+♀* 🧏0+♂* 🧑+🤝+🧑 🧑+🧑+🧒 🧑+🧑+🧒+🧒 🧑+🧒 \
🧑+🧒+🧒 🧑0+⚕* 🧑0+⚖* 🧑0+✈* 🧑0+🌾 🧑0+🍳 🧑0+🍼 🧑0+🎄 🧑0+🎓 🧑0+🎤 🧑0+🎨 \
🧑0+🏫 🧑0+🏭 🧑0+💻 🧑0+💼 🧑0+🔧 🧑0+🔬 🧑0+🚀 🧑0+🚒 🧑0+🦯 🧑0+🦯+➡* 🧑0+🦰 \
🧑0+🦱 🧑0+🦲 🧑0+🦳 🧑0+🦼 🧑0+🦼+➡* 🧑0+🦽 🧑0+🦽+➡* 🧑0+🩰 🧑2+🤝+🧑2 \
🧑3+❤*+💋+🧑3 🧑3+❤*+🧑3 🧑3+🐰+🧑3 🧑3+🫯+🧑3 🧔0+♀* 🧔0+♂* 🧖0+♀* 🧖0+♂* \
🧗0+♀* 🧗0+♂* 🧘0+♀* 🧘0+♂* 🧙0+♀* 🧙0+♂* 🧚0+♀* 🧚0+♂* 🧛0+♀* 🧛0+♂* \
🧜0+♀* 🧜0+♂* 🧝0+♀* 🧝0+♂* 🧞+♀* 🧞+♂* 🧟+♀* 🧟+♂* 🫱3+🫲3";

/// The strings with a property such as `RGI_Emoji`, including single characters.
pub fn lookup(name: &str) -> Option<Vec<Vec<u32>>> {
    Some(match name {
        "Basic_Emoji" => basic(),
        "Emoji_Keycap_Sequence" => {
            "#*0123456789".chars().map(|c| vec![u32::from(c), EMOJI_STYLE, 0x20E3]).collect()
        }
        "RGI_Emoji_Modifier_Sequence" => {
            let bases = points("Emoji_Modifier_Base");
            bases.flat_map(|base| SKIN_TONES.map(move |tone| vec![base, tone])).collect()
        }
        "RGI_Emoji_Flag_Sequence" => {
            let letter = |b: u8| REGIONAL_A + u32::from(b - b'A');
            FLAGS.split(' ').map(|code| code.bytes().map(letter).collect()).collect()
        }
        "RGI_Emoji_Tag_Sequence" => ["gbeng", "gbsct", "gbwls"]
            .map(|region| {
                let tags = region.chars().map(|c| 0xE0000 + u32::from(c));
                std::iter::once(0x1F3F4).chain(tags).chain([0xE007F]).collect()
            })
            .into(),
        "RGI_Emoji_ZWJ_Sequence" => JOINED.split(' ').flat_map(joined).collect(),
        "RGI_Emoji" => [
            "Basic_Emoji",
            "Emoji_Keycap_Sequence",
            "RGI_Emoji_Modifier_Sequence",
            "RGI_Emoji_Flag_Sequence",
            "RGI_Emoji_Tag_Sequence",
            "RGI_Emoji_ZWJ_Sequence",
        ]
        .into_iter()
        .filter_map(lookup)
        .flatten()
        .collect(),
        _ => return None,
    })
}

fn points(property: &str) -> impl Iterator<Item = u32> {
    let set = binary(property).unwrap_or_default();
    set.ranges().to_vec().into_iter().flat_map(|(start, end)| start..=end)
}

fn basic() -> Vec<Vec<u32>> {
    let coloured = binary("Emoji_Presentation").unwrap_or_default();
    points("Emoji")
        .filter(|c| *c > 0x39 && !(REGIONAL_A..REGIONAL_A + 26).contains(c))
        .map(|c| if coloured.contains(c) { vec![c] } else { vec![c, EMOJI_STYLE] })
        .collect()
}

/// The sequences an entry of `JOINED` stands for.
fn joined(entry: &str) -> Vec<Vec<u32>> {
    // With the tones used so far.
    let mut sequences = vec![(Vec::new(), Vec::new())];
    for c in entry.chars() {
        let mut next = Vec::new();
        for (sequence, tones) in sequences {
            let with = |point| [sequence.as_slice(), &[point]].concat();
            match c {
                '+' => next.push((with(JOINER), tones)),
                '*' => next.push((with(EMOJI_STYLE), tones)),
                '0'..='3' => {
                    if c == '0' {
                        next.push((sequence.clone(), tones.clone()));
                    }
                    for tone in SKIN_TONES.filter(|t| c != '3' || !tones.contains(t)) {
                        next.push((with(tone), vec![tone]));
                    }
                }
                _ => next.push((with(u32::from(c)), tones)),
            }
        }
        sequences = next;
    }
    sequences.into_iter().map(|(sequence, _)| sequence).collect()
}
