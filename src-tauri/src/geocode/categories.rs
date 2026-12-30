//! Hebrew POI category lexicon: query phrases such as "בית כנסת" / "תחנת דלק" are mapped to the
//! OSM category values stored in `pois.category`, and category values get their Hebrew label.
//!
//! Category values are the raw OSM tag values (`supermarket`, `place_of_worship`, …). Places of
//! worship carry the religion as a suffix (`place_of_worship:jewish`) so that synagogues, mosques
//! and churches can be told apart both in the label and in the lexicon.
use std::sync::OnceLock;

use super::norm::{strip_he, tokens};

/// (query phrase, category values it stands for). A value without `:` matches every category
/// with that base; a value with `:` matches exactly.
const LEXICON: &[(&str, &[&str])] = &[
    // religion
    ("בית כנסת", &["place_of_worship:jewish"]),
    ("בית הכנסת", &["place_of_worship:jewish"]),
    ("בתי כנסת", &["place_of_worship:jewish"]),
    ("ביהכנס", &["place_of_worship:jewish"]),
    ("ביהכנ", &["place_of_worship:jewish"]),
    ("בית תפילה", &["place_of_worship"]),
    ("ישיבה", &["place_of_worship:jewish", "college", "school"]),
    ("ישיבת", &["place_of_worship:jewish", "college", "school"]),
    ("כולל", &["place_of_worship:jewish"]),
    ("בית מדרש", &["place_of_worship:jewish"]),
    ("בית המדרש", &["place_of_worship:jewish"]),
    ("ביהמד", &["place_of_worship:jewish"]),
    ("מקווה", &["mikveh", "mikvah", "public_bath"]),
    ("מקוה", &["mikveh", "mikvah", "public_bath"]),
    ("בית עלמין", &["grave_yard", "cemetery"]),
    ("בית קברות", &["grave_yard", "cemetery"]),
    // education
    ("בית ספר", &["school"]),
    ("בתי ספר", &["school"]),
    ("ביהס", &["school"]),
    ("ביס", &["school"]),
    ("תיכון", &["school"]),
    ("גן ילדים", &["kindergarten"]),
    ("גני ילדים", &["kindergarten"]),
    ("גנון", &["kindergarten"]),
    ("מעון", &["kindergarten", "childcare"]),
    ("פעוטון", &["kindergarten", "childcare"]),
    ("אוניברסיטה", &["university"]),
    ("אוניברסיטת", &["university"]),
    ("מכללה", &["college"]),
    ("מכללת", &["college"]),
    ("ספרייה", &["library"]),
    ("ספריה", &["library"]),
    ("ספריית", &["library"]),
    // health
    ("בית חולים", &["hospital"]),
    ("בית החולים", &["hospital"]),
    ("בתי חולים", &["hospital"]),
    ("ביח", &["hospital"]),
    ("מרכז רפואי", &["hospital", "clinic"]),
    ("קופת חולים", &["clinic", "doctors"]),
    ("קופח", &["clinic", "doctors"]),
    ("מרפאה", &["clinic", "doctors"]),
    ("מרפאת", &["clinic", "doctors", "dentist"]),
    ("רופא", &["doctors", "clinic"]),
    ("רופאים", &["doctors", "clinic"]),
    ("רופא שיניים", &["dentist"]),
    ("מרפאת שיניים", &["dentist"]),
    ("שיניים", &["dentist"]),
    ("וטרינר", &["veterinary"]),
    ("וטרינרי", &["veterinary"]),
    ("בית מרקחת", &["pharmacy"]),
    ("מרקחת", &["pharmacy"]),
    ("פארם", &["pharmacy", "chemist"]),
    ("סופר פארם", &["pharmacy", "chemist"]),
    ("בית אבות", &["nursing_home", "social_facility"]),
    ("דיור מוגן", &["nursing_home", "social_facility"]),
    // food & shopping
    ("סופר", &["supermarket", "convenience"]),
    ("סופרמרקט", &["supermarket"]),
    ("סופר מרקט", &["supermarket"]),
    ("מכולת", &["convenience", "supermarket"]),
    ("מינימרקט", &["convenience", "supermarket"]),
    ("מיני מרקט", &["convenience", "supermarket"]),
    ("מסעדה", &["restaurant", "fast_food"]),
    ("מסעדת", &["restaurant", "fast_food"]),
    ("מסעדות", &["restaurant", "fast_food"]),
    ("בית קפה", &["cafe"]),
    ("קפה", &["cafe"]),
    ("קפיטריה", &["cafe"]),
    ("מזון מהיר", &["fast_food"]),
    ("פלאפל", &["fast_food", "restaurant"]),
    ("פיצה", &["fast_food", "restaurant"]),
    ("פיצריה", &["fast_food", "restaurant"]),
    ("שווארמה", &["fast_food", "restaurant"]),
    ("שוארמה", &["fast_food", "restaurant"]),
    ("המבורגר", &["fast_food", "restaurant"]),
    ("מאפייה", &["bakery"]),
    ("מאפיה", &["bakery"]),
    ("קונדיטוריה", &["bakery", "pastry"]),
    ("קניון", &["mall"]),
    ("מרכז קניות", &["mall"]),
    ("מרכז מסחרי", &["mall"]),
    ("שוק", &["marketplace"]),
    ("חנות בגדים", &["clothes"]),
    ("בגדים", &["clothes"]),
    ("חנות ספרים", &["books"]),
    ("חנות נעליים", &["shoes"]),
    ("חנות חשמל", &["electronics"]),
    ("אלקטרוניקה", &["electronics"]),
    ("חנות צעצועים", &["toys"]),
    ("חנות פרחים", &["florist"]),
    ("מספרה", &["hairdresser"]),
    ("מכבסה", &["laundry", "dry_cleaning"]),
    // money & services
    ("בנק", &["bank"]),
    ("סניף בנק", &["bank"]),
    ("כספומט", &["atm"]),
    ("בנקט", &["atm"]),
    ("דואר", &["post_office"]),
    ("סניף דואר", &["post_office"]),
    ("בית דואר", &["post_office"]),
    ("משטרה", &["police"]),
    ("תחנת משטרה", &["police"]),
    ("כיבוי אש", &["fire_station"]),
    ("תחנת כיבוי", &["fire_station"]),
    ("עירייה", &["townhall", "government"]),
    ("עיריית", &["townhall", "government"]),
    ("מועצה", &["townhall", "government"]),
    ("מועצה מקומית", &["townhall", "government"]),
    ("מועצה אזורית", &["townhall", "government"]),
    ("מתנס", &["community_centre"]),
    ("מרכז קהילתי", &["community_centre"]),
    ("בית העם", &["community_centre"]),
    // transport
    ("תחנת דלק", &["fuel"]),
    ("תחנת תדלוק", &["fuel"]),
    ("דלק", &["fuel"]),
    ("חניון", &["parking"]),
    ("חניה", &["parking"]),
    ("חנייה", &["parking"]),
    ("תחנת רכבת", &["station", "halt"]),
    ("רכבת", &["station", "halt"]),
    ("תחנה מרכזית", &["bus_station"]),
    ("תחנת אוטובוס מרכזית", &["bus_station"]),
    ("שדה תעופה", &["aerodrome", "terminal"]),
    ("נמל תעופה", &["aerodrome", "terminal"]),
    ("מוסך", &["car_repair"]),
    ("שטיפת רכב", &["car_wash"]),
    ("שטיפת מכוניות", &["car_wash"]),
    ("השכרת רכב", &["car_rental"]),
    // lodging
    ("מלון", &["hotel"]),
    ("בית מלון", &["hotel"]),
    ("מלונות", &["hotel"]),
    ("אכסניה", &["hostel", "guest_house"]),
    ("אכסניית", &["hostel", "guest_house"]),
    ("הוסטל", &["hostel"]),
    ("צימר", &["guest_house", "chalet", "apartment"]),
    ("צימרים", &["guest_house", "chalet", "apartment"]),
    // leisure & culture
    ("קולנוע", &["cinema"]),
    ("בית קולנוע", &["cinema"]),
    ("סינמה", &["cinema"]),
    ("תיאטרון", &["theatre"]),
    ("תאטרון", &["theatre"]),
    ("מוזיאון", &["museum"]),
    ("מוזאון", &["museum"]),
    ("חדר כושר", &["fitness_centre", "gym", "sports_centre"]),
    ("מכון כושר", &["fitness_centre", "gym", "sports_centre"]),
    ("כושר", &["fitness_centre", "gym", "sports_centre"]),
    ("בריכה", &["swimming_pool", "water_park"]),
    ("בריכת שחייה", &["swimming_pool"]),
    ("בריכת שחיה", &["swimming_pool"]),
    ("קאנטרי", &["sports_centre", "swimming_pool"]),
    ("מרכז ספורט", &["sports_centre"]),
    ("אצטדיון", &["stadium"]),
    ("מגרש", &["pitch", "sports_centre"]),
    ("מגרש כדורגל", &["pitch", "stadium"]),
    ("מגרש ספורט", &["pitch", "sports_centre"]),
    ("גן שעשועים", &["playground"]),
    ("גינת משחקים", &["playground"]),
    ("מגרש משחקים", &["playground"]),
    ("פארק", &["park", "garden"]),
    ("גינה", &["garden", "park"]),
    ("גינת", &["garden", "park"]),
    ("גן ציבורי", &["park", "garden"]),
    ("פארק ציבורי", &["park"]),
    ("חוף", &["beach"]),
    ("חוף ים", &["beach"]),
    ("חוף רחצה", &["beach"]),
    ("מעיין", &["spring"]),
    ("מעיינות", &["spring"]),
    ("תצפיות", &["viewpoint"]),
    ("חניון לילה", &["camp_site"]),
    ("חניוני לילה", &["camp_site"]),
    ("קמפינג", &["camp_site"]),
    ("חניון קמפינג", &["camp_site"]),
    // facilities & emergency
    ("שירותים ציבוריים", &["toilets"]),
    ("שירותי ציבור", &["toilets"]),
    ("בית שימוש", &["toilets"]),
    ("טואלט", &["toilets"]),
    ("ברזייה", &["drinking_water"]),
    ("ברזיה", &["drinking_water"]),
    ("ברזיית", &["drinking_water"]),
    ("מי שתייה", &["drinking_water"]),
    ("מקלט", &["shelter"]),
    ("מקלט ציבורי", &["shelter"]),
    ("מקלטים", &["shelter"]),
    ("דפיברילטור", &["defibrillator"]),
    ("דפיברילטורים", &["defibrillator"]),
    ("מכשיר החייאה", &["defibrillator"]),
    // enforcement cameras (OSM) and cellular antennas (Ministry of Environmental Protection)
    ("מצלמת אכיפה", &["speed_camera", "red_light_camera"]),
    ("מצלמות אכיפה", &["speed_camera", "red_light_camera"]),
    ("מצלמת מהירות", &["speed_camera"]),
    ("מצלמות מהירות", &["speed_camera"]),
    ("מצלמת רמזור", &["red_light_camera"]),
    ("מצלמות רמזור", &["red_light_camera"]),
    ("אנטנה", &["antenna"]),
    ("אנטנות", &["antenna"]),
    ("אנטנה סלולרית", &["antenna"]),
    ("אנטנות סלולריות", &["antenna"]),
    ("אתר סלולרי", &["antenna"]),
    ("אנטנות בהקמה", &["antenna:planned"]),
    ("תצפית", &["viewpoint"]),
    ("נקודת תצפית", &["viewpoint"]),
    ("מצפה", &["viewpoint", "observatory"]),
    ("אתר ארכאולוגי", &["archaeological_site", "ruins"]),
    ("עתיקות", &["archaeological_site", "ruins"]),
    ("אנדרטה", &["memorial", "monument"]),
    ("אנדרטת", &["memorial", "monument"]),
    ("יד לבנים", &["memorial", "monument"]),
    ("אטרקציה", &["attraction"]),
    // businesses (Overture Maps, see overture.rs; OSM uses the same values where it has them)
    ("עורך דין", &["lawyer"]),
    ("עורכי דין", &["lawyer"]),
    ("עורכת דין", &["lawyer"]),
    ("משרד עורכי דין", &["lawyer"]),
    ("נוטריון", &["lawyer"]),
    ("תיווך", &["estate_agent"]),
    ("מתווך", &["estate_agent"]),
    ("משרד תיווך", &["estate_agent"]),
    ("נדלן", &["estate_agent"]),
    ("סוכן ביטוח", &["insurance"]),
    ("סוכנות ביטוח", &["insurance"]),
    ("ביטוח", &["insurance"]),
    ("רואה חשבון", &["accountant"]),
    ("רואי חשבון", &["accountant"]),
    ("יועץ מס", &["accountant"]),
    ("הנהלת חשבונות", &["accountant"]),
    ("משכנתאות", &["financial"]),
    ("יועץ משכנתאות", &["financial"]),
    ("חלפן", &["financial"]),
    ("המרת מטבע", &["financial"]),
    ("צ'יינג'", &["financial"]),
    ("תכשיטים", &["jewelry", "jewellery"]),
    ("חנות תכשיטים", &["jewelry", "jewellery"]),
    ("רהיטים", &["furniture"]),
    ("חנות רהיטים", &["furniture"]),
    ("מזרנים", &["furniture"]),
    ("כלי בית", &["furniture", "houseware"]),
    ("חומרי בניין", &["hardware", "doityourself"]),
    ("טמבור", &["hardware", "doityourself"]),
    ("כלי עבודה", &["hardware", "doityourself"]),
    ("משתלה", &["garden_centre"]),
    ("משתלת", &["garden_centre"]),
    ("מתנות", &["gift"]),
    ("חנות מתנות", &["gift"]),
    ("חנות סלולר", &["mobile_phone"]),
    ("סלולר", &["mobile_phone"]),
    ("מעבדת סלולר", &["mobile_phone"]),
    ("חנות מחשבים", &["computer"]),
    ("מחשבים", &["computer"]),
    ("מעבדת מחשבים", &["computer"]),
    ("חנות אופניים", &["bicycle"]),
    ("אופניים", &["bicycle"]),
    ("חנות חיות", &["pet"]),
    ("חנות לחיות מחמד", &["pet"]),
    ("ציוד ספורט", &["sports"]),
    ("ציוד טיולים", &["sports"]),
    ("ציוד מחנאות", &["sports"]),
    ("אטליז", &["butcher"]),
    ("קצביה", &["butcher"]),
    ("קצבייה", &["butcher"]),
    ("ירקן", &["greengrocer"]),
    ("ירקות ופירות", &["greengrocer"]),
    ("חנות דגים", &["seafood"]),
    ("מעדנייה", &["deli"]),
    ("מעדניה", &["deli"]),
    ("חנות טבע", &["health_food"]),
    ("בית טבע", &["health_food"]),
    ("גלידה", &["confectionery", "ice_cream"]),
    ("גלידרייה", &["confectionery", "ice_cream"]),
    ("גלידריה", &["confectionery", "ice_cream"]),
    ("ממתקים", &["confectionery"]),
    ("קייטרינג", &["catering"]),
    ("אולם אירועים", &["events"]),
    ("אולמות", &["events"]),
    ("גן אירועים", &["events"]),
    ("הפקת אירועים", &["events"]),
    ("צלם", &["photographer"]),
    ("צלמת", &["photographer"]),
    ("סטודיו לצילום", &["photographer"]),
    ("בית דפוס", &["printing"]),
    ("שילוט", &["printing"]),
    ("סוכנות נסיעות", &["travel_agency"]),
    ("סוכן נסיעות", &["travel_agency"]),
    ("נגרייה", &["carpenter"]),
    ("נגריה", &["carpenter"]),
    ("קבלן", &["contractor"]),
    ("קבלן שיפוצים", &["contractor"]),
    ("שיפוצניק", &["contractor"]),
    ("מיזוג אוויר", &["hvac"]),
    ("מזגנים", &["hvac"]),
    ("טכנאי מזגנים", &["hvac"]),
    ("אינסטלטור", &["plumber"]),
    ("אינסטלציה", &["plumber"]),
    ("שרברב", &["plumber"]),
    ("חשמלאי", &["electrician"]),
    ("מנעולן", &["locksmith"]),
    ("אדריכל", &["architect"]),
    ("אדריכלית", &["architect"]),
    ("אדריכלות", &["architect"]),
    ("עיצוב פנים", &["architect"]),
    ("מעצבת פנים", &["architect"]),
    ("תופרת", &["tailor"]),
    ("תיקוני בגדים", &["tailor"]),
    ("אופטיקה", &["optician"]),
    ("אופטיקאי", &["optician"]),
    ("אופטומטריסט", &["optician"]),
    ("משקפיים", &["optician"]),
    ("פיזיותרפיה", &["physiotherapist"]),
    ("פיזיותרפיסט", &["physiotherapist"]),
    ("ריפוי בעיסוק", &["physiotherapist"]),
    ("קלינאית תקשורת", &["physiotherapist"]),
    ("פסיכולוג", &["psychotherapist"]),
    ("פסיכולוגית", &["psychotherapist"]),
    ("טיפול רגשי", &["psychotherapist"]),
    ("דיאטנית", &["nutrition"]),
    ("תזונאית", &["nutrition"]),
    ("רפואה משלימה", &["alternative"]),
    ("רפואה טבעית", &["alternative"]),
    ("דיקור", &["alternative"]),
    ("רפלקסולוגיה", &["alternative"]),
    ("קוסמטיקאית", &["beauty"]),
    ("קוסמטיקה", &["beauty", "cosmetics"]),
    ("מכון יופי", &["beauty"]),
    ("פאות", &["wigs"]),
    ("פאנית", &["wigs"]),
    ("סלון פאות", &["wigs"]),
    ("סוכנות רכב", &["car"]),
    ("מגרש רכב", &["car"]),
    ("חלפים", &["car_parts"]),
    ("חלקי חילוף", &["car_parts"]),
    ("חלפים לרכב", &["car_parts"]),
    ("צמיגים", &["tyres"]),
    ("פנצ'ריה", &["tyres"]),
    ("פנצ'רייה", &["tyres"]),
    ("פנצריה", &["tyres"]),
    ("בית ספר לנהיגה", &["driving_school"]),
    ("מורה נהיגה", &["driving_school"]),
    ("חוגים", &["training", "studio"]),
    ("שיעורים פרטיים", &["training"]),
    ("גלריה", &["gallery"]),
    ("עמותה", &["association"]),
    ("עמותת", &["association"]),
];

/// Hebrew label of a stored category value.
pub fn label(cat: &str) -> String {
    let (base, sub) = match cat.split_once(':') {
        Some((b, s)) => (b, s),
        None => (cat, ""),
    };
    match base {
        "place_of_worship" => match sub {
            "jewish" => "בית כנסת",
            _ => "בית תפילה",
        },
        "speed_camera" => "מצלמת מהירות",
        "red_light_camera" => "מצלמת רמזור",
        "antenna" => match sub {
            "planned" => "אנטנה סלולרית בהקמה",
            _ => "אנטנה סלולרית",
        },
        "mall" => "קניון",
        "restaurant" => "מסעדה",
        "cafe" => "בית קפה",
        "fast_food" => "מזון מהיר",
        "bank" => "בנק",
        "atm" => "כספומט",
        "pharmacy" | "chemist" => "בית מרקחת",
        "hospital" => "בית חולים",
        "clinic" | "doctors" => "מרפאה",
        "dentist" => "רופא שיניים",
        "veterinary" => "וטרינר",
        "nursing_home" | "social_facility" => "בית אבות",
        "school" => "בית ספר",
        "university" => "אוניברסיטה",
        "college" => "מכללה",
        "kindergarten" | "childcare" => "גן ילדים",
        "library" => "ספרייה",
        "fuel" => "תחנת דלק",
        "police" => "משטרה",
        "fire_station" => "כיבוי אש",
        "post_office" => "דואר",
        "theatre" => "תיאטרון",
        "cinema" => "קולנוע",
        "supermarket" => "סופרמרקט",
        "convenience" => "מכולת",
        "bakery" | "pastry" => "מאפייה",
        "hotel" => "מלון",
        "hostel" => "הוסטל",
        "guest_house" | "chalet" => "צימר",
        "apartment" => "דירת נופש",
        "museum" => "מוזיאון",
        "attraction" => "אטרקציה",
        "viewpoint" => "תצפית",
        "park" => "פארק",
        "garden" => "גן",
        "playground" => "גן שעשועים",
        "stadium" => "אצטדיון",
        "pitch" => "מגרש ספורט",
        "sports_centre" => "מרכז ספורט",
        "fitness_centre" | "gym" => "חדר כושר",
        "swimming_pool" => "בריכה",
        "water_park" => "פארק מים",
        "station" | "halt" => "תחנת רכבת",
        "bus_station" => "תחנה מרכזית",
        "aerodrome" => "שדה תעופה",
        "terminal" => "טרמינל",
        "parking" => "חניון",
        "car_repair" => "מוסך",
        "car_wash" => "שטיפת רכב",
        "car_rental" => "השכרת רכב",
        "bicycle_rental" => "השכרת אופניים",
        "charging_station" => "עמדת טעינה",
        "taxi" => "תחנת מוניות",
        "beach" => "חוף",
        "peak" => "פסגה",
        "spring" => "מעיין",
        "camp_site" => "חניון לילה",
        "toilets" => "שירותים ציבוריים",
        "drinking_water" => "ברזייה",
        "shelter" => "מקלט",
        "defibrillator" => "דפיברילטור",
        "monument" => "אנדרטה",
        "memorial" => "אנדרטת זיכרון",
        "archaeological_site" => "אתר ארכאולוגי",
        "ruins" => "חורבה",
        "townhall" | "government" => "מוסד ממשלתי",
        "community_centre" => "מתנ״ס",
        "marketplace" => "שוק",
        "clothes" => "חנות בגדים",
        "shoes" => "חנות נעליים",
        "books" => "חנות ספרים",
        "toys" => "חנות צעצועים",
        "florist" => "חנות פרחים",
        "electronics" => "חנות חשמל",
        "hairdresser" => "מספרה",
        "laundry" | "dry_cleaning" => "מכבסה",
        "department_store" => "חנות כלבו",
        "mikveh" | "mikvah" | "public_bath" => "מקווה",
        "grave_yard" | "cemetery" => "בית עלמין",
        "public_building" => "מבנה ציבור",
        "company" | "office" => "משרד",
        "information" => "מרכז מידע",
        "artwork" => "יצירת אמנות",
        "observatory" => "מצפה",
        "lawyer" => "עורך דין",
        "estate_agent" => "תיווך נדל״ן",
        "insurance" => "סוכנות ביטוח",
        "accountant" => "רואה חשבון",
        "financial" => "שירותים פיננסיים",
        "jewelry" | "jewellery" => "תכשיטים",
        "furniture" | "houseware" => "רהיטים וכלי בית",
        "hardware" | "doityourself" => "חומרי בניין וכלי עבודה",
        "garden_centre" => "משתלה",
        "gift" => "פרחים ומתנות",
        "mobile_phone" => "חנות סלולר",
        "computer" => "מחשבים",
        "bicycle" => "חנות אופניים",
        "pet" => "חיות מחמד",
        "sports" => "ציוד ספורט וטיולים",
        "shop" => "חנות",
        "butcher" => "אטליז",
        "greengrocer" => "ירקות ופירות",
        "seafood" => "חנות דגים",
        "deli" => "מעדנייה",
        "alcohol" => "חנות משקאות",
        "health_food" => "חנות טבע",
        "winery" => "יקב",
        "confectionery" | "ice_cream" => "גלידה וממתקים",
        "catering" => "קייטרינג",
        "events" => "אירועים",
        "photographer" => "צילום",
        "printing" => "דפוס ושילוט",
        "travel_agency" => "סוכנות נסיעות",
        "carpenter" => "נגר",
        "contractor" => "קבלן / שיפוצים",
        "hvac" => "מיזוג אוויר",
        "plumber" => "אינסטלטור",
        "electrician" => "חשמלאי",
        "locksmith" => "מנעולן",
        "architect" => "אדריכלות ועיצוב פנים",
        "tailor" => "תפירה ותיקונים",
        "home_service" => "שירותים לבית",
        "optician" => "אופטיקה",
        "physiotherapist" => "פיזיותרפיה ושיקום",
        "psychotherapist" => "טיפול וייעוץ",
        "nutrition" => "תזונה",
        "alternative" => "רפואה משלימה",
        "beauty" => "מכון יופי",
        "wigs" => "פאות",
        "cosmetics" | "perfumery" => "קוסמטיקה ובישום",
        "car" => "סוכנות רכב",
        "car_parts" => "חלפים לרכב",
        "tyres" => "צמיגים",
        "driving_school" => "בית ספר לנהיגה",
        "training" => "לימודים וחוגים",
        "studio" => "סטודיו",
        "gallery" => "גלריה",
        "leisure" => "בילוי ופנאי",
        "association" => "עמותה / ארגון",
        "industrial" => "תעשייה",
        "farm" => "חקלאות",
        "business" => "עסק",
        other => other,
    }
    .to_string()
}

/// Category of points the app never shows (churches and mosques); see [`normalize`].
pub const HIDDEN: &str = "hidden";

pub fn is_hidden(cat: &str) -> bool {
    cat == HIDDEN
}

/// Words in a place-of-worship name that mark a church or a mosque (Hebrew, Arabic, English).
const NOT_SYNAGOGUE: &[&str] = &[
    "כנסיי", "כנסית", "כנסיה", "מסגד", "מנזר", "קתדרל", "בזיליק", "קפלה", "ג'אמע", "جامع", "مسجد", "كنيسة", "دير", "church", "mosque", "monastery",
    "cathedral", "basilica", "chapel", "convent",
];

/// Parts of a synagogue's name that mark a stream other than the Orthodox one (only Orthodox
/// synagogues are listed).
const OTHER_STREAM: &[&str] = &[
    "רפורמי", "קונסרבטיב", "יהדות מתקדמת", "התנועה המסורתית", "משיחיים", "משיחית", "שוויוני", "karaite", "masorti", "messianic", "reconstructionist", "egalitarian",
];
/// Whole Hebrew words ("מקראי קודש" is not Karaite).
const KARAITE_WORDS: &[&str] = &["קראי", "קראים", "קראית", "קראיים", "הקראי", "הקראים", "הקראית", "לקראים"];
/// Whole words that say it only in a synagogue's name (a "Reform Pilates" studio is not Reform).
const OTHER_STREAM_WORDS: &[&str] = &["reform", "conservative", "progressive", "liberal"];

/// Names of churches and mosques under any category (stricter than [`NOT_SYNAGOGUE`]: "دير" is
/// in village names, "convent" in "convention").
const CHURCH_MOSQUE: &[&str] =
    &["כנסיי", "כנסית", "כנסיה", "מסגד", "מנזר", "קתדרל", "בזיליק", "مسجد", "كنيسة", "church", "mosque", "monastery", "cathedral", "basilica"];

fn words(lower: &str) -> impl Iterator<Item = &str> {
    lower.split(|c: char| !c.is_alphanumeric())
}

/// Does a synagogue's name say Reform, Conservative, Karaite and the like?
pub fn other_stream(name: &str) -> bool {
    let lower = name.to_lowercase();
    OTHER_STREAM.iter().any(|w| lower.contains(w)) || words(&lower).any(|w| OTHER_STREAM_WORDS.contains(&w) || KARAITE_WORDS.contains(&w))
}

/// A point of any category whose name is a church's, a mosque's or another stream's.
pub fn named_hidden(name: &str) -> bool {
    let lower = name.to_lowercase();
    CHURCH_MOSQUE.iter().any(|w| lower.contains(w)) || OTHER_STREAM.iter().any(|w| lower.contains(w)) || words(&lower).any(|w| KARAITE_WORDS.contains(&w))
}

/// OSM `denomination=*` values of the streams that are not listed.
pub fn other_denomination(denomination: &str) -> bool {
    denomination.split(';').any(|d| {
        matches!(
            d.trim().to_ascii_lowercase().as_str(),
            "reform" | "conservative" | "karaite" | "progressive" | "liberal" | "masorti" | "reconstructionist" | "messianic" | "messianic_jewish" | "humanistic" | "renewal" | "egalitarian"
        )
    })
}

/// The category to use for a stored POI: churches and mosques become [`HIDDEN`] (never listed,
/// drawn or found); a place of worship without a religion tag whose name is Hebrew and is not a
/// church or mosque is a synagogue (OSM often omits `religion=jewish`, which left such
/// synagogues out of the synagogue layer and without prayer times). Indexes built before this
/// rule are corrected on read; new builds store the corrected value.
pub fn normalize(cat: &str, name: &str) -> Option<&'static str> {
    match cat {
        "place_of_worship:christian" | "place_of_worship:muslim" => Some(HIDDEN),
        "place_of_worship:jewish" if other_stream(name) => Some(HIDDEN),
        "place_of_worship" if other_stream(name) => Some(HIDDEN),
        // a church or a mosque filed as a sight, a ruin, a hostel …; a business of another stream
        c if !c.starts_with("place_of_worship") && named_hidden(name) => Some(HIDDEN),
        "place_of_worship" => {
            let lower = name.to_lowercase();
            if NOT_SYNAGOGUE.iter().any(|w| lower.contains(w)) {
                Some(HIDDEN)
            } else if name.chars().any(|c| ('\u{05d0}'..='\u{05ea}').contains(&c)) && !name.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)) {
                Some("place_of_worship:jewish")
            } else {
                // no religion tag and no Hebrew name: some other religion's
                Some(HIDDEN)
            }
        }
        _ => None,
    }
}

/// Does the stored category `cat` belong to the category set `set`?
pub fn matches(cat: &str, set: &[&str]) -> bool {
    let base = cat.split_once(':').map_or(cat, |(b, _)| b);
    set.iter().any(|s| if s.contains(':') { *s == cat } else { *s == base })
}

struct Entry {
    toks: Vec<String>,
    cats: &'static [&'static str],
}

fn entries() -> &'static [Entry] {
    static E: OnceLock<Vec<Entry>> = OnceLock::new();
    E.get_or_init(|| {
        let mut v: Vec<Entry> = LEXICON
            .iter()
            .map(|(p, cats)| Entry { toks: tokens(p).iter().map(|t| strip_he(t).to_string()).collect(), cats })
            .filter(|e| !e.toks.is_empty())
            .collect();
        // longest phrases first so the scan below prefers them
        v.sort_by_key(|c| std::cmp::Reverse(c.toks.len()));
        v
    })
}

/// A category phrase found in a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatMatch {
    /// Index range of the matched tokens in the query token list.
    pub start: usize,
    pub end: usize,
    pub cats: &'static [&'static str],
}

/// Find the longest category phrase in normalized query tokens (`norm::tokens`). The last query
/// token may be an unfinished prefix (>= 2 chars) of the phrase's last word, so the category is
/// recognised while the user is still typing ("בית כנ").
pub fn detect(q: &[String]) -> Option<CatMatch> {
    if q.is_empty() {
        return None;
    }
    let qs: Vec<&str> = q.iter().map(|t| strip_he(t)).collect();
    let mut best: Option<CatMatch> = None;
    for e in entries() {
        let n = e.toks.len();
        if let Some(b) = &best {
            if b.end - b.start > n {
                break;
            }
        }
        if n > qs.len() {
            continue;
        }
        for start in 0..=qs.len() - n {
            let end = start + n;
            let full = (0..n).all(|i| qs[start + i] == e.toks[i]);
            let typing = !full
                && end == qs.len()
                && n >= 2
                && (0..n - 1).all(|i| qs[start + i] == e.toks[i])
                && qs[end - 1].chars().count() >= 2
                && e.toks[n - 1].starts_with(qs[end - 1]);
            if full || typing {
                let better = match &best {
                    None => true,
                    Some(b) => n > b.end - b.start || (n == b.end - b.start && start < b.start),
                };
                if better {
                    best = Some(CatMatch { start, end, cats: e.cats });
                }
                break;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Vec<String> {
        tokens(s)
    }

    #[test]
    fn detects_phrases() {
        let m = detect(&t("בית כנסת חניכי הישיבות")).unwrap();
        assert_eq!((m.start, m.end), (0, 2));
        assert!(m.cats.contains(&"place_of_worship:jewish"));
        let m = detect(&t("בית הכנסת הגדול")).unwrap();
        assert_eq!((m.start, m.end), (0, 2));
        let m = detect(&t("ביה\"ס אורט")).unwrap();
        assert_eq!((m.start, m.end), (0, 1));
        assert_eq!(m.cats, &["school"]);
        let m = detect(&t("תחנת דלק")).unwrap();
        assert_eq!(m.cats, &["fuel"]);
        // longest match wins over the shorter "דלק"
        assert_eq!((m.start, m.end), (0, 2));
        let m = detect(&t("סופר פארם רוטשילד")).unwrap();
        assert_eq!((m.start, m.end), (0, 2));
        assert!(m.cats.contains(&"pharmacy"));
        assert!(detect(&t("הרצל 12")).is_none());
        assert!(detect(&t("תל אביב")).is_none());
    }

    #[test]
    fn detects_while_typing() {
        let m = detect(&t("בית כנ")).unwrap();
        assert_eq!((m.start, m.end), (0, 2));
        assert!(detect(&t("בית כ")).is_none());
        assert!(detect(&t("בית")).is_none());
    }

    #[test]
    fn labels_and_matching() {
        assert_eq!(label("place_of_worship:jewish"), "בית כנסת");
        assert_eq!(label("place_of_worship"), "בית תפילה");
        assert_eq!(label("supermarket"), "סופרמרקט");
        assert!(matches("place_of_worship:jewish", &["place_of_worship"]));
        assert!(matches("place_of_worship:jewish", &["place_of_worship:jewish"]));
        assert!(!matches("place_of_worship:muslim", &["place_of_worship:jewish"]));
        assert!(!matches("school", &["place_of_worship"]));
        assert_eq!(label("defibrillator"), "דפיברילטור");
        assert_eq!(label("drinking_water"), "ברזייה");
    }

    #[test]
    fn churches_and_mosques_hidden_untagged_synagogues_found() {
        assert_eq!(normalize("place_of_worship:christian", "כנסיית הקבר"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship:muslim", "מסגד עומר"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship", "בית הכנסת אשכנז"), Some("place_of_worship:jewish"));
        assert_eq!(normalize("place_of_worship", "ישיבת הר''ן"), Some("place_of_worship:jewish"));
        assert_eq!(normalize("place_of_worship", "כנסיית הבשורה"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship", "مسجد الجزار"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship", "St. George Church"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship", "مقام النبي شعيب"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship:jewish", "חב\"ד"), None);
        assert_eq!(normalize("fuel", "פז"), None);
        // only Orthodox synagogues
        assert_eq!(normalize("place_of_worship:jewish", "בית כנסת רפורמי כל הנשמה"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship:jewish", "בית הכנסת הקראי"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship", "קהילה קונסרבטיבית"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship:jewish", "Reform Synagogue"), Some(HIDDEN));
        assert_eq!(normalize("place_of_worship:jewish", "בית כנסת מקראי קודש"), None);
        assert_eq!(normalize("place_of_worship:jewish", "בית כנסת מסורתי אוהל יצחק"), None);
        assert!(other_denomination("reform") && other_denomination("Karaite") && !other_denomination("orthodox") && !other_denomination(""));
        assert!(!other_stream("Reformer Pilates"));
        // under any category
        assert_eq!(normalize("attraction", "כנסיית הקבר"), Some(HIDDEN));
        assert_eq!(normalize("ruins", "מסגד זרנוגה"), Some(HIDDEN));
        assert_eq!(normalize("events", "פלונית - רבה רפורמית"), Some(HIDDEN));
        assert_eq!(normalize("fitness_centre", "Reform Pilates"), None);
        assert_eq!(normalize("studio", "רפורמר פילאטיס"), None);
        assert_eq!(normalize("restaurant", "מסעדה מקראית"), None);
        assert_eq!(normalize("conference_centre", "Convention Center"), None);
        assert!(detect(&t("מסגד")).is_none() || !detect(&t("מסגד")).unwrap().cats.iter().any(|c| c.contains("muslim")));
    }

    #[test]
    fn new_categories() {
        for (q, c) in [("ברזייה", "drinking_water"), ("דפיברילטור", "defibrillator"), ("מקלט", "shelter"), ("חניון לילה", "camp_site"), ("שירותים ציבוריים", "toilets"), ("מצלמות אכיפה", "speed_camera"), ("אנטנות סלולריות", "antenna")] {
            let m = detect(&t(q)).unwrap_or_else(|| panic!("{q}"));
            assert!(m.cats.contains(&c), "{q}: {:?}", m.cats);
        }
    }
}
