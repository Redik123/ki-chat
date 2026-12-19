//! Les fenêtres que ki-chat voit, avec leur exécutable : pour vérifier
//! qu'un jeu protégé par un anti-triche a bien un nom.
//! `cargo run -p ki-video --example fenetres`

fn main() {
    for f in ki_video::list_windows() {
        println!("{:<44} {}", f.process, f.title);
    }
}
