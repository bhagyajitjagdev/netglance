//! Prints the settings schema template; `make schema` writes it to
//! `data/netglance.gschema.xml.in`.

fn main() {
    print!("{}", netglance_core::settings::schema_template());
}
