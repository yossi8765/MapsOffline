//! Businesses from the Overture Maps Foundation's "places" theme (CDLA-Permissive-2.0; mostly
//! business pages published by Meta, some from Microsoft, Foursquare and AllThePlaces): lawyers,
//! dentists, garages, shops, tradesmen … with a phone and an address – the kinds OpenStreetMap
//! in Israel largely lacks (~95,000 OSM points against ~190,000 here).
//!
//! `tools/overture-places.py` extracts the places inside Israel's bounding box into
//! `downloads/overture-places.jsonl.gz` (the weekly data build runs it and publishes the file
//! next to the packages, so a build on a user's machine only downloads those ~22 MB). This
//! module decides what is kept ([`keep`]), names its category ([`category`]) and formats the
//! details; the builder merges the result into `pois`, an OSM point of the same name or phone
//! nearby winning (it only gets the details it lacks).
//!
//! The source is noisy, so the rules are conservative: only places that probably exist
//! (confidence) at a known street address, in Israel; kinds OSM or an official register covers
//! better (banks, fuel stations, hospitals' own category, nature, transport) are left to them;
//! night life, churches and mosques are never taken.
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use serde::Deserialize;

use super::info::{phone_key, PoiInfo};

pub const FILE: &str = "overture-places.jsonl.gz";
/// The copy published with the weekly data (see tools/ci-data.sh).
const URL: &str = "https://github.com/yossi8765/MapsOffline/releases/download/data-latest/overture-places.jsonl.gz";
/// Overture publishes monthly; a local copy this fresh is not downloaded again.
const FRESH_DAYS: u64 = 21;

/// One business to add to the index.
#[derive(Debug, Clone)]
pub struct Biz {
    pub name: String,
    /// category value as stored in `pois.category` (see `categories::label`)
    pub cat: &'static str,
    pub lon: f64,
    pub lat: f64,
    pub conf: f32,
    pub info: PoiInfo,
}

#[derive(Debug, Default)]
pub struct Loaded {
    /// Overture release, e.g. "2026-12-16.0"
    pub release: String,
    /// places in the file
    pub read: usize,
    /// of them on a town-centre pile (no real location), dropped
    pub unlocated: usize,
    pub places: Vec<Biz>,
}

#[derive(Deserialize, Default)]
struct Raw {
    #[serde(default)]
    n: String,
    c: Option<String>,
    t: Option<String>,
    #[serde(default)]
    cf: f32,
    st: Option<String>,
    #[serde(default)]
    p: Vec<String>,
    w: Option<String>,
    a: Option<String>,
    l: Option<String>,
    cc: Option<String>,
    b: Option<String>,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
}

#[derive(Deserialize)]
struct Header {
    release: String,
}

fn has_hebrew(s: &str) -> bool {
    s.chars().any(|c| ('\u{05d0}'..='\u{05ea}').contains(&c))
}

/// Words in a name that mark a place the app does not list (night life, gambling, tattoo
/// parlours; churches and mosques as in `categories::normalize`).
const NAME_BLOCK: &[&str] = &[
    "פאב", "מועדון לילה", "קזינו", "פוקר", "הימורים", "קעקוע", "נרגילה", "נערות ליווי", "חשפנות", "כנסיי", "כנסית", "כנסיה", "מסגד", "מנזר", "קתדרל", "בזיליק",
    "מיסיון", "משיחי", "ג'אמע", "جامع", "مسجد", "كنيسة", "nightclub", "night club", "casino", "poker", "tattoo", "hookah", "shisha", "strip club", "escort",
    "church", "mosque", "monastery", "cathedral", "basilica", "chapel", "convent", "missionary", "messianic",
];

/// Whole words (Latin) that block a name; as substrings they would hit "public" …
const WORD_BLOCK: &[&str] = &["pub"];

fn name_blocked(name: &str) -> bool {
    let lower = name.to_lowercase();
    NAME_BLOCK.iter().any(|w| lower.contains(w)) || lower.split(|c: char| !c.is_alphanumeric()).any(|w| WORD_BLOCK.contains(&w))
}

/// Is this record worth listing? Confidence is Overture's estimate that the place exists.
/// A record without a street address sits on its town's centre (dozens piled on one spot), so
/// an address is required unless the place is all but certain.
fn keep(r: &Raw) -> bool {
    let name = r.n.trim();
    if name.chars().count() < 2 || name_blocked(name) {
        return false;
    }
    if matches!(r.st.as_deref(), Some("permanently_closed" | "temporarily_closed" | "closed")) {
        return false;
    }
    let b = crate::paths::BBOX_ISRAEL;
    if !(r.x >= b[0] && r.x <= b[2] && r.y >= b[1] && r.y <= b[3]) {
        return false;
    }
    // Israel; a record filed under the Palestinian territories only when it is written in
    // Hebrew (Ariel, Ma'ale Adumim, Jerusalem's east are filed there)
    if r.cc.as_deref() != Some("IL") && !has_hebrew(name) && !r.l.as_deref().is_some_and(has_hebrew) {
        return false;
    }
    let addr = r.a.as_deref().map(str::trim).unwrap_or("");
    let numbered = addr.chars().any(|c| c.is_ascii_digit());
    let phone = r.p.iter().any(|p| phone_key(p).is_some());
    if r.cf >= 0.85 {
        true
    } else if r.cf >= 0.5 {
        !addr.is_empty()
    } else {
        r.cf >= 0.35 && numbered && phone
    }
}

/// Never listed.
const DROP: &str = "";

/// Category by Overture's taxonomy leaf (precise) – None when the leaf says nothing useful.
fn by_leaf(t: &str) -> Option<&'static str> {
    let words: Vec<&str> = t.split('_').collect();
    let has = |w: &str| words.contains(&w);
    // night life and the like, whatever the exact leaf (juice / salad / espresso bars are food)
    if (has("bar") && !has("juice") && !has("salad") && !has("espresso") && !has("sushi"))
        || has("pub")
        || has("gastropub")
        || has("lounge")
        || has("nightlife")
        || has("casino")
        || has("hookah")
        || has("karaoke")
        || has("adult")
        || has("brewery")
        || has("distillery")
        || has("cannabis")
        || has("gambling")
        || has("betting")
    {
        return Some(DROP);
    }
    // other religions' places of worship
    if t.ends_with("place_of_worship") && t != "jewish_place_of_worship" {
        return Some(DROP);
    }
    Some(match t {
        // --- left to OSM and the official registers, or junk in this source
        "bank" | "bank_or_credit_union" | "atm" | "gas_station" | "fueling_station" | "police_station" | "fire_station" | "train_station" | "bus_station"
        | "airport" | "parking" | "beach" | "park" | "national_park" | "nature_reserve" | "playground" | "dog_park" | "campground" | "historic_site"
        | "monument" | "mountain" | "river" | "lake" | "geographic_entities" | "land_feature" | "forest" | "bridge" | "public_plaza" | "hiking_trail"
        | "military_site" | "military_base" | "stadium_arena" | "campus_building" | "dance_club" | "music_venue" | "comedy_club" | "tattoo_and_piercing"
        | "tanning_salon" | "psychic_advising" | "astrological_advising" | "public_restroom" | "public_fountain" | "waterfall" | "cemetery"
        | "jail_or_prison" | "sculpture_statue" | "garden" | "pier" | "lighthouse" | "castle" | "fort" | "hot_springs" | "marina" => DROP,

        // --- food
        "pizza_restaurant" | "burger_restaurant" | "fast_food_restaurant" | "chicken_restaurant" | "sandwich_shop" | "food_truck_stand" | "falafel_restaurant"
        | "shawarma_restaurant" | "hot_dog_restaurant" => "fast_food",
        "restaurant" | "diner" | "food_court" => "restaurant",
        "coffee_shop" | "cafe" | "smoothie_juice_bar" | "juice_bar" | "tea_room" | "bubble_tea_shop" => "cafe",
        "bakery" | "bagel_shop" | "donut_shop" | "pastry_shop" | "cupcake_shop" => "bakery",
        "ice_cream_shop" | "gelato_shop" | "frozen_yogurt_shop" | "dessert_shop" | "candy_store" | "chocolatier" => "confectionery",
        "delicatessen" | "specialty_foods_store" | "cheese_shop" => "deli",
        "caterer" => "catering",
        "supermarket" => "supermarket",
        "grocery_store" | "convenience_store" | "organic_grocery_store" => "convenience",
        "butcher_shop" => "butcher",
        "produce_store" | "farmers_market" => "greengrocer",
        "fishmonger" => "seafood",
        "liquor_store" | "wine_shop" => "alcohol",
        "health_food_store" | "vitamin_and_supplement_store" => "health_food",
        "winery" => "winery",

        // --- health
        "dental_clinic" | "cosmetic_dentistry" | "orthodontist" | "dentist" | "endodontist" | "periodontist" | "oral_surgeon" | "pediatric_dentist" => "dentist",
        "pharmacy" | "pharmacy_and_drug_store" => "pharmacy",
        "optometry" | "eyewear_store" | "vision_or_eye_care_clinic" | "ophthalmology" | "optician" => "optician",
        "veterinarian" | "animal_hospital" => "veterinary",
        "naturopathic_medicine" | "acupuncture" | "massage_therapy" | "chiropractor" | "reflexology" | "homeopathic_medicine" | "complementary_and_alternative_medicine" => {
            "alternative"
        }
        "physical_therapy" | "occupational_therapy" | "speech_therapy" | "physical_medicine_and_rehabilitation" => "physiotherapist",
        "counseling" | "psychology" | "psychotherapy" | "life_coach" | "psychiatry" | "behavioral_or_mental_health_clinic" | "family_counseling" => "psychotherapist",
        "nutrition_service" | "dietitian" => "nutrition",
        "retirement_home" | "senior_living_facility" | "assisted_living_facility" | "nursing_home" => "nursing_home",
        // "hospital" here is any practice; the real hospitals are all in OSM
        "hospital" | "health_care" | "doctors_office" | "outpatient_care_facility" | "medical_service_organization" | "surgery" | "orthopedics"
        | "plastic_and_reconstructive_surgery" | "obstetrics_and_gynecology" | "pediatric_clinic" | "primary_care_or_general_clinic" | "dermatology"
        | "specialized_health_care" | "specialized_medical_facility" | "medical_service" | "diagnostics_imaging_or_lab_service" | "emergency_or_urgent_care_facility"
        | "reproductive_perinatal_and_womens_care" | "cardiology" | "internal_medicine" | "ear_nose_and_throat" | "urology" | "neurology" | "podiatry"
        | "medical_center" => "doctors",

        // --- beauty
        "hair_salon" | "barber" | "hair_extensions" | "hair_replacement" => "hairdresser",
        "wig_store" => "wigs",
        "beauty_salon" | "nail_salon" | "skin_care_and_makeup" | "laser_hair_removal" | "hair_removal" | "makeup_artist" | "spa" | "day_spa" | "health_spa"
        | "eyelash_service" | "eyebrow_service" | "waxing" | "personal_or_beauty_service" => "beauty",
        "beauty_supply_store" | "hair_supply_store" | "cosmetics_and_fragrance_store" | "personal_care_and_beauty_store" | "perfume_store" => "cosmetics",

        // --- law, money, property
        "attorney_or_law_firm" | "legal_service" | "notary_public" => "lawyer",
        "real_estate_service" | "real_estate_agent" | "commercial_real_estate" | "real_estate_investment" | "home_developer" | "property_management"
        | "housing_or_property_service" => "estate_agent",
        "insurance_agency" => "insurance",
        "accountant" | "tax_service" | "bookkeeper" | "payroll_service" => "accountant",
        "financial_service" | "financial_advising" | "mortgage_broker" | "investing" | "money_transfer_service" | "currency_exchange" | "trusts"
        | "installment_loans" | "appraisal_service" | "check_cashing_payday_loans" => "financial",

        // --- shops
        "clothing_store" | "womens_clothing_store" | "mens_clothing_store" | "childrens_clothing_store" | "fashion_boutique" | "fashion_and_apparel_store"
        | "bridal_shop" | "lingerie_store" | "sportswear_store" | "fashion_accessories_store" | "second_hand_store" | "hat_shop" | "formal_wear_store"
        | "maternity_wear_store" | "baby_gear_and_furniture_store" | "uniform_store" => "clothes",
        "shoe_store" => "shoes",
        "jewelry_store" | "jewelry_and_watches_manufacturer" | "watch_store" => "jewelry",
        "furniture_store" | "mattress_store" | "carpet_store" | "lighting_store" | "home_goods_store" | "linen_store" | "kitchen_supply_store"
        | "home_decor_store" | "bedding_and_bath_store" => "furniture",
        "hardware_store" | "home_improvement_store" | "building_supply_store" | "lumber_store" | "hardware_home_and_garden_store" | "paint_store"
        | "tile_store" | "flooring_store" => "hardware",
        "nursery_and_gardening_store" => "garden_centre",
        "flowers_and_gifts_store" | "florist" | "gift_shop" => "gift",
        "mobile_phone_store" => "mobile_phone",
        "electronics_store" | "appliance_store" | "audio_visual_equipment_store" | "car_stereo_store" | "camera_store" => "electronics",
        "computer_store" | "it_service_and_computer_repair" | "computer_repair" => "computer",
        "toy_store" | "toys_and_games_store" => "toys",
        "bookstore" | "books_music_and_video_store" | "religious_items_store" => "books",
        "bike_store" => "bicycle",
        "pet_store" | "pet_groomer" | "animal_or_pet_service" | "animal_and_pet_store" | "pet_sitting_or_boarding" | "dog_trainer" => "pet",
        "sporting_goods_store" | "outdoor_store" => "sports",
        "shopping_mall" => "mall",
        "department_store" | "warehouse_club_store" | "discount_store" | "superstore" => "department_store",
        "shopping" | "specialty_store" => "shop",

        // --- vehicles
        "automotive_repair" | "auto_body_shop" | "motorcycle_repair" | "automotive_service" | "vehicle_service" | "auto_electrical_repair"
        | "auto_glass_service" | "oil_change_station" | "transmission_repair" | "towing_service" => "car_repair",
        "tire_dealer_and_repair" => "tyres",
        "auto_detailing" | "car_wash" => "car_wash",
        "auto_dealer" | "motorcycle_dealer" | "auto_company" | "vehicle_dealer" | "used_car_dealer" | "truck_dealer" => "car",
        "auto_parts_store" | "vehicle_parts_store" => "car_parts",
        "car_rental_service" | "truck_rental_service" => "car_rental",
        "driving_school" => "driving_school",

        // --- education
        "school" | "elementary_school" | "middle_school" | "high_school" | "religious_school" | "private_school" | "public_school" => "school",
        "preschool" | "day_care_preschool" | "child_care_and_day_care" => "kindergarten",
        "college_university" => "college",
        "education" | "specialty_school" | "music_school" | "art_school" | "language_school" | "tutoring_service" | "educational_service"
        | "place_of_learning" | "cooking_school" | "vocational_and_technical_school" | "test_preparation" | "educational_facility" => "training",
        "library" => "library",

        // --- sport and leisure
        "gym" | "fitness_trainer" | "sport_or_fitness_facility" | "fitness_studio" => "fitness_centre",
        "pilates_studio" | "yoga_studio" | "dance_studio" | "martial_arts_club" | "boxing_gym" | "gymnastics_center" => "studio",
        "swimming_pool" => "swimming_pool",
        "sports_and_recreation" | "sport_league" | "professional_sport_team" | "sport_team" | "soccer_field" | "tennis_court" | "horse_riding" | "surfing"
        | "sport_or_recreation_club" | "sport_court" | "sport_field" | "skate_park" | "skating_rink" | "bowling_alley" | "golf_course" => "sports_centre",
        "museum" | "history_museum" | "art_museum" | "science_museum" | "childrens_museum" => "museum",
        "art_gallery" => "gallery",
        "theatre_venue" | "auditorium" | "performing_arts_venue" => "theatre",
        "movie_theater" => "cinema",
        "community_center" | "cultural_center" => "community_centre",
        "escape_room" | "amusement_park" | "arts_and_entertainment" | "gaming_venue" | "arcade" | "amusement_attraction" | "zoo" | "aquarium"
        | "water_park" | "animal_attraction" | "science_attraction" => "leisure",

        // --- lodging
        "hotel" | "resort" => "hotel",
        "lodging" | "holiday_rental_home" | "bed_and_breakfast" | "lodge" | "private_lodging" | "inn" | "cabin" | "vacation_rental_agent" => "guest_house",
        "hostel" => "hostel",

        // --- events
        "party_and_event_planning" | "wedding_planning" | "event_or_party_service" | "event_venue" | "venue_and_event_space" | "banquet_hall"
        | "wedding_venue" | "party_supply_store" => "events",
        "event_photography_service" | "photographer" | "photography_studio" | "session_photography" => "photographer",

        // --- services
        "printing_service" | "sign_making" | "t_shirt_printing_service" | "copy_shop" => "printing",
        "travel_service" | "tour_operator" | "travel_agent" | "travel_agency" => "travel_agency",
        "carpenter" => "carpenter",
        "contractor" | "building_or_construction_service" | "masonry_concrete" | "roofing" | "painting" | "handyman" | "structural_engineer"
        | "engineering_service" => "contractor",
        "hvac_service" => "hvac",
        "plumbing" => "plumber",
        "electrician" => "electrician",
        "key_and_locksmith" => "locksmith",
        "interior_design" | "architectural_designer" | "architect" | "design_service" | "landscape_architect" => "architect",
        "laundromat" | "dry_cleaning" | "laundry_service" => "laundry",
        "sewing_and_alterations" | "shoe_repair" => "tailor",
        "home_service" | "windows_installation" | "glass_and_mirror_sales_service" | "pest_control_service" | "landscaping" | "appliance_repair_service"
        | "home_security" | "furniture_assembly" | "pool_cleaning" | "gardener" | "home_cleaning" | "countertop_installation" | "mover" | "solar_installation"
        | "fence_and_gate_sales_service" | "fire_protection_service" | "home_inspector" | "carpet_cleaning" | "janitorial_service" | "television_service_provider" => {
            "home_service"
        }
        "post_office" => "post_office",
        "government_office" | "town_hall" | "courthouse" | "embassy" | "community_and_government" | "government_department" | "civic_center" => "government",
        "social_or_community_service" | "non_governmental_association" | "youth_organization" | "civic_organization" | "religious_organization"
        | "family_service" | "charity_organization" | "labor_union" | "political_organization" => "association",
        "jewish_place_of_worship" => "place_of_worship:jewish",
        "manufacturer" | "industrial_company" | "industrial_equipment_manufacturer" | "machine_shop" | "metal_fabricator" | "textile_manufacturer"
        | "commercial_industrial" | "wholesaler" | "food_beverage_distributor" | "supplier_or_distributor" | "industrial_facility_or_service" => "industrial",
        "farm" | "agriculture" | "agricultural_service" => "farm",
        _ => {
            return if t.ends_with("_restaurant") || t.ends_with("house_restaurant") || t == "steakhouse" {
                Some("restaurant")
            } else if t.ends_with("_law") {
                Some("lawyer")
            } else if t.ends_with("_store") || t.ends_with("_shop") {
                Some("shop")
            } else if t.ends_with("_clinic") {
                Some("doctors")
            } else {
                None
            };
        }
    })
}

/// Category by Overture's broad class, for leaves [`by_leaf`] does not know.
fn by_basic(c: &str) -> &'static str {
    if let Some(known) = by_leaf(c) {
        return known;
    }
    match c {
        "casual_eatery" | "food_service" | "food_and_drink" => "restaurant",
        "food_and_beverage_store" => "convenience",
        "wellness_service" => "beauty",
        "home_service" => "home_service",
        "lodging" => "guest_house",
        // professional, technical, media, B2B … services
        _ => "business",
    }
}

/// The index category of an Overture place, or None when the kind is not listed.
pub fn category(leaf: Option<&str>, basic: Option<&str>) -> Option<&'static str> {
    // a dropped broad class drops its leaves too ("bar" → "wine_bar", "sports_bar" …)
    if basic.and_then(by_leaf) == Some(DROP) {
        return None;
    }
    let cat = match leaf.and_then(by_leaf) {
        Some(c) => c,
        None => basic.map_or("business", by_basic),
    };
    (cat != DROP).then_some(cat)
}

/// "+97235544077" → "03-5544077", "+972528545223" → "052-8545223"; other numbers as written.
pub fn phone_display(p: &str) -> Option<String> {
    let d = phone_key(p)?;
    if !d.starts_with('0') || !(9..=10).contains(&d.len()) {
        return Some(p.trim().to_string());
    }
    let cut = if d.len() == 10 { 3 } else { 2 };
    Some(format!("{}-{}", &d[..cut], &d[cut..]))
}

/// Social pages and messaging links are not a website.
fn website(w: &str) -> Option<String> {
    let w = w.trim();
    let lower = w.to_lowercase();
    const SOCIAL: &[&str] = &["facebook.", "instagram.", "wa.me", "whatsapp.", "tiktok.", "youtube.", "youtu.be", "linktr.ee", "t.me/", "twitter.", "x.com/", "linkedin.", "bit.ly"];
    if !(lower.starts_with("http://") || lower.starts_with("https://")) || w.len() > 120 || SOCIAL.iter().any(|s| lower.contains(s)) {
        return None;
    }
    Some(w.to_string())
}

fn clip(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    s.chars().take(max).collect::<String>().trim_end().to_string()
}

/// A vague category made precise by the name: the source files many businesses under "shopping",
/// "professional service" or a community organisation although the name says what they are.
fn refine(cat: &'static str, name: &str) -> &'static str {
    if !matches!(cat, "business" | "shop" | "association" | "home_service" | "doctors" | "beauty" | "training" | "industrial") {
        return cat;
    }
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["שיניים", "dental", "dentist"]) {
        return "dentist";
    }
    // whole words: "מרפאה" / "מרפאות" (a clinic) contain "פאה" / "פאות"
    if n.split(|c: char| !c.is_alphanumeric()).any(|w| {
        let w = w.strip_prefix('ה').or_else(|| w.strip_prefix('ל')).or_else(|| w.strip_prefix('ו')).unwrap_or(w);
        matches!(w, "פאה" | "פאות" | "פאנית" | "פאניות" | "wig" | "wigs" | "sheitel" | "sheitels")
    }) {
        return "wigs";
    }
    // the rest only replaces a category that says nothing
    if matches!(cat, "doctors" | "beauty" | "training") {
        return cat;
    }
    const BY_NAME: &[(&[&str], &str)] = &[
        (&["בית כנסת", "בית הכנסת", "ביהכנ\"ס"], "place_of_worship:jewish"),
        (&["עורך דין", "עורכי דין", "עורכת דין", "עו\"ד", "עו״ד", "law office", "law firm"], "lawyer"),
        (&["רואה חשבון", "רואי חשבון", "רו\"ח", "רו״ח"], "accountant"),
        (&["תיווך", "נדל\"ן", "נדל״ן", "נדלן", "real estate"], "estate_agent"),
        (&["ביטוח"], "insurance"),
        (&["משכנתא"], "financial"),
        (&["נגרי", "נגרות"], "carpenter"),
        (&["אינסטלטור", "אינסטלציה"], "plumber"),
        (&["חשמלאי"], "electrician"),
        (&["מנעולן"], "locksmith"),
        (&["מזגנ", "מיזוג"], "hvac"),
        (&["שיפוצ", "קבלן"], "contractor"),
        (&["מוסך"], "car_repair"),
        (&["צמיג", "פנצ'ר"], "tyres"),
        (&["מספרה", "מספרת", "עיצוב שיער", "barber"], "hairdresser"),
        (&["אטליז", "קצביי", "קצבי"], "butcher"),
        (&["מאפיי", "מאפה", "קונדיטורי"], "bakery"),
        (&["קייטרינג"], "catering"),
        (&["גן ילדים", "פעוטון", "משפחתון"], "kindergarten"),
        (&["משתלה", "משתלת"], "garden_centre"),
        (&["אופטיק"], "optician"),
        (&["וטרינר"], "veterinary"),
        (&["בית מרקחת"], "pharmacy"),
        (&["בית דפוס", "דפוס "], "printing"),
        (&["צלם", "צילום", "photography"], "photographer"),
        (&["אדריכל", "עיצוב פנים"], "architect"),
        (&["רהיט", "מזרנ"], "furniture"),
        (&["תכשיט"], "jewelry"),
        (&["אולם אירועים", "גן אירועים", "אולמי"], "events"),
    ];
    BY_NAME.iter().find(|(words, _)| has(words)).map_or(cat, |(_, c)| c)
}

/// What tells two addresses on one spot apart: the house number, else the text.
fn address_key(a: Option<&str>) -> String {
    let a = a.unwrap_or("").trim();
    let digits: String = a.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        a.to_lowercase()
    } else {
        digits
    }
}

/// Records the source could not locate all get their town's centre: up to ~290 businesses with
/// different addresses on one point. Returns the points that are such a pile (three different
/// addresses on exactly the same coordinates; an office building has one).
fn centre_piles(rows: &[Raw]) -> rustc_hash::FxHashSet<(u64, u64)> {
    let mut at: rustc_hash::FxHashMap<(u64, u64), rustc_hash::FxHashSet<String>> = Default::default();
    for r in rows {
        at.entry((r.x.to_bits(), r.y.to_bits())).or_default().insert(address_key(r.a.as_deref()));
    }
    at.into_iter().filter(|(_, keys)| keys.len() >= 3).map(|(p, _)| p).collect()
}

fn convert(r: Raw) -> Option<Biz> {
    if !keep(&r) {
        return None;
    }
    let cat = refine(category(r.t.as_deref(), r.c.as_deref())?, &r.n);
    // only a Hebrew-named synagogue is one for certain (see categories::normalize)
    if cat == "place_of_worship:jewish" && !has_hebrew(&r.n) {
        return None;
    }
    // only Orthodox synagogues and communities are listed
    if super::categories::named_hidden(&r.n) {
        return None;
    }
    if matches!(cat, "place_of_worship:jewish" | "association" | "community_centre" | "training" | "school") && super::categories::other_stream(&r.n) {
        return None;
    }
    let info = PoiInfo {
        phone: r.p.iter().find_map(|p| phone_display(p)),
        website: r.w.as_deref().and_then(website),
        address: r.a.as_deref().map(|a| clip(a, 90)).filter(|a| !a.is_empty()),
        brand: r.b.as_deref().map(|b| clip(b, 60)).filter(|b| !b.is_empty()),
        ..Default::default()
    };
    Some(Biz { name: clip(&r.n, 80), cat, lon: r.x, lat: r.y, conf: r.cf, info })
}

/// Read the extract; places are returned most certain first (the builder keeps the first of
/// several records of one business).
pub fn load(path: &Path) -> anyhow::Result<Loaded> {
    let f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut out = Loaded::default();
    let mut rows: Vec<Raw> = Vec::new();
    for (i, line) in BufReader::new(flate2::read::MultiGzDecoder::new(f)).lines().enumerate() {
        let line = line?;
        if i == 0 {
            out.release = serde_json::from_str::<Header>(&line).context("overture header")?.release;
            continue;
        }
        let Ok(r) = serde_json::from_str::<Raw>(&line) else { continue };
        rows.push(r);
    }
    out.read = rows.len();
    let piles = centre_piles(&rows);
    out.unlocated = rows.iter().filter(|r| piles.contains(&(r.x.to_bits(), r.y.to_bits()))).count();
    out.places = rows.into_iter().filter(|r| !piles.contains(&(r.x.to_bits(), r.y.to_bits()))).filter_map(convert).collect();
    out.places.sort_by(|a, b| b.conf.total_cmp(&a.conf));
    Ok(out)
}

fn fresh(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(FRESH_DAYS * 86_400))
}

fn fetch(dest: &Path) -> anyhow::Result<()> {
    let client = crate::data::download::http_client()?;
    let r = client.get(URL).timeout(Duration::from_secs(300)).send().with_context(|| format!("GET {URL}"))?;
    if r.status().as_u16() == 418 {
        anyhow::bail!("{}", crate::data::download::blocked_message(URL));
    }
    let bytes = r.error_for_status()?.bytes()?;
    anyhow::ensure!(bytes.len() > 1_000_000 && bytes.starts_with(&[0x1f, 0x8b]), "not the places file ({} bytes)", bytes.len());
    let tmp = dest.with_extension("part");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

/// The businesses for an Israel build: the extract in `dir` (the downloads folder), downloaded
/// when missing or old. Never fails the build – without the file the index has OSM only.
pub fn for_build(dir: &Path, report: &dyn Fn(&str)) -> Loaded {
    let path: PathBuf = dir.join(FILE);
    if !fresh(&path) {
        report("מוריד את מאגר העסקים (Overture Maps)");
        if let Err(e) = fetch(&path) {
            log::warn!("Overture places not downloaded: {e:#}");
        }
    }
    if !path.is_file() {
        return Loaded::default();
    }
    report("קורא את מאגר העסקים (Overture Maps)");
    match load(&path) {
        Ok(l) => {
            log::info!("Overture {}: {} of {} places kept ({} without a real location)", l.release, l.places.len(), l.read, l.unlocated);
            l
        }
        Err(e) => {
            log::warn!("Overture places skipped: {e:#}");
            Loaded::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(name: &str, t: &str, cf: f32, addr: Option<&str>, phone: Option<&str>) -> Raw {
        Raw {
            n: name.into(),
            t: Some(t.into()),
            cf,
            a: addr.map(Into::into),
            p: phone.map(|p| vec![p.to_string()]).unwrap_or_default(),
            cc: Some("IL".into()),
            x: 34.8,
            y: 32.08,
            ..Default::default()
        }
    }

    #[test]
    fn categories() {
        assert_eq!(category(Some("attorney_or_law_firm"), Some("attorney_or_law_firm")), Some("lawyer"));
        assert_eq!(category(Some("divorce_and_family_law"), Some("attorney_or_law_firm")), Some("lawyer"));
        assert_eq!(category(Some("sushi_restaurant"), Some("restaurant")), Some("restaurant"));
        assert_eq!(category(Some("pizza_restaurant"), Some("restaurant")), Some("fast_food"));
        assert_eq!(category(Some("wig_store"), Some("shopping")), Some("wigs"));
        assert_eq!(category(Some("antique_store"), Some("shopping")), Some("shop"));
        assert_eq!(category(Some("hospital"), Some("hospital")), Some("doctors"));
        assert_eq!(category(Some("smoothie_juice_bar"), Some("casual_eatery")), Some("cafe"));
        assert_eq!(category(Some("something_new"), Some("home_service")), Some("home_service"));
        assert_eq!(category(None, None), Some("business"));
        assert_eq!(category(Some("jewish_place_of_worship"), None), Some("place_of_worship:jewish"));
        // never listed
        for t in ["bar", "wine_bar", "pub", "dance_club", "hookah_bar", "christian_place_of_worship", "muslim_place_of_worship", "casino", "tattoo_and_piercing"] {
            assert_eq!(category(Some(t), None), None, "{t}");
        }
        assert_eq!(category(Some("tapas_bar"), Some("casual_eatery")), None);
        assert_eq!(category(Some("some_new_leaf"), Some("bar")), None);
        // left to OSM and the registers
        for t in ["bank", "gas_station", "train_station", "mountain", "historic_site"] {
            assert_eq!(category(Some(t), Some(t)), None, "{t}");
        }
    }

    #[test]
    fn keep_rules() {
        assert!(keep(&raw("נגריית הצפון", "carpenter", 0.6, Some("הנפח 3"), None)));
        // certain enough without an address
        assert!(keep(&raw("נגריית הצפון", "carpenter", 0.9, None, None)));
        // no address: it would sit on the town centre
        assert!(!keep(&raw("נגריית הצפון", "carpenter", 0.6, None, Some("+972528545223"))));
        // doubtful: only with a house number and a phone
        assert!(keep(&raw("נגריית הצפון", "carpenter", 0.4, Some("הנפח 3"), Some("+972528545223"))));
        assert!(!keep(&raw("נגריית הצפון", "carpenter", 0.4, Some("הנפח"), Some("+972528545223"))));
        assert!(!keep(&raw("נגריית הצפון", "carpenter", 0.2, Some("הנפח 3"), Some("+972528545223"))));
        // names
        assert!(!keep(&raw("הפאב של מוישה", "restaurant", 0.9, Some("הנפח 3"), None)));
        assert!(!keep(&raw("Mike's Pub", "restaurant", 0.9, Some("הנפח 3"), None)));
        assert!(keep(&raw("Public Storage", "storage_facility", 0.9, Some("הנפח 3"), None)));
        assert!(keep(&raw("Barber Shop", "barber", 0.9, Some("הנפח 3"), None)));
        assert!(!keep(&raw("St. George Church", "restaurant", 0.9, Some("x 1"), None)));
        // outside Israel's records: Hebrew only
        let mut r = raw("Ramallah Sweets", "bakery", 0.9, Some("Main 1"), None);
        r.cc = Some("PS".into());
        assert!(!keep(&r));
        r.n = "מאפיית אריאל".into();
        assert!(keep(&r));
        let mut closed = raw("נגריית הצפון", "carpenter", 0.9, Some("הנפח 3"), None);
        closed.st = Some("permanently_closed".into());
        assert!(!keep(&closed));
    }

    #[test]
    fn details() {
        assert_eq!(phone_display("+97235544077").as_deref(), Some("03-5544077"));
        assert_eq!(phone_display("+972528545223").as_deref(), Some("052-8545223"));
        assert_eq!(phone_display("+972722000202").as_deref(), Some("072-2000202"));
        assert_eq!(website("https://www.value2.co.il/").as_deref(), Some("https://www.value2.co.il/"));
        assert_eq!(website("https://www.instagram.com/x/"), None);
        assert_eq!(website("https://wa.me/972547542148?text=a"), None);
        let b = convert(raw("  Nafis   נאפיס ", "restaurant", 0.99, Some("HaMada St 5"), Some("+97299563621"))).unwrap();
        assert_eq!((b.name.as_str(), b.cat), ("Nafis נאפיס", "restaurant"));
        assert_eq!(b.info.phone.as_deref(), Some("09-9563621"));
        // a synagogue only under a Hebrew name
        assert!(convert(raw("Beit Knesset", "jewish_place_of_worship", 0.9, Some("a 1"), None)).is_none());
    }

    #[test]
    fn refined_by_name() {
        assert_eq!(refine("shop", "פאות בתיה"), "wigs");
        assert_eq!(refine("doctors", "Dr. Mike Frenkin Dental Clinic"), "dentist");
        assert_eq!(refine("association", "בית כנסת קרית גנים ראשון לציון"), "place_of_worship:jewish");
        assert_eq!(refine("doctors", "מרפאה וטרינרית לוטוס"), "doctors");
        assert_eq!(refine("business", "מרפאות חוץ"), "business");
        assert_eq!(refine("shop", "סלון הפאות של רחל"), "wigs");
        assert_eq!(refine("business", "שלום כהן, משרד עורכי דין"), "lawyer");
        assert_eq!(refine("shop", "קצב בן קצב"), "shop");
        // a precise category stays
        assert_eq!(refine("restaurant", "מסעדת עורכי דין"), "restaurant");
        assert_eq!(refine("beauty", "מספרת יופי"), "beauty");
    }

    #[test]
    fn town_centre_piles() {
        let at = |x: f64, addr: &str| Raw { x, y: 31.2333, a: Some(addr.into()), ..Default::default() };
        // three addresses on one point: nobody is really there
        let rows = vec![at(34.7833, "בן צבי 10"), at(34.7833, "שח\"ל 19"), at(34.7833, "הנרי קנדל 14"), at(34.9, "הרצל 5"), at(34.9, "Herzl St 5"), at(34.9, "הרצל 5 קומה 2")];
        let piles = centre_piles(&rows);
        assert!(piles.contains(&(34.7833f64.to_bits(), 31.2333f64.to_bits())));
        // an office building: one house number
        assert!(!piles.contains(&(34.9f64.to_bits(), 31.2333f64.to_bits())));
    }

    /// The real extract: `OVERTURE_FILE=<path> cargo test --lib geocode::overture -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_file() {
        let Ok(p) = std::env::var("OVERTURE_FILE") else { return };
        let l = load(Path::new(&p)).unwrap();
        let mut by: std::collections::BTreeMap<&str, usize> = Default::default();
        for b in &l.places {
            *by.entry(b.cat).or_default() += 1;
        }
        let mut v: Vec<_> = by.into_iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        println!("Overture {}: {} of {} kept; phone {}", l.release, l.places.len(), l.read, l.places.iter().filter(|b| b.info.phone.is_some()).count());
        println!("{v:?}");
    }
}
