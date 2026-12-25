//! The symbols of TeX math, from the registry of `mdwright-latex` 0.1.3.

/// Commands with one Unicode form: the name and the form, in pairs.
const SYMBOLS: &str = "\
    Delta Δ  Gamma Γ  Im ℑ  Lambda Λ  Leftarrow ⇐  Leftrightarrow ⇔  Longleftarrow ⟸ \
    Longleftrightarrow ⟺  Longrightarrow ⟹  Omega Ω  Phi Φ  Pi Π  Psi Ψ  Re ℜ \
    Rightarrow ⇒  Sigma Σ  Theta Θ  Upsilon Υ  Vert ‖  Xi Ξ  aleph ℵ  alpha α  amalg ⨿ \
    angle ∠  approx ≈  arccos arccos  arcsin arcsin  arctan arctan  arg arg  ast ∗ \
    asymp ≍  backslash \\  beta β  beth ℶ  bigcap ⋂  bigcup ⋃  bigoplus ⨁  bigotimes ⨂ \
    bigsqcup ⨆  bigvee ⋁  bigwedge ⋀  boxtimes ⊠  bullet •  cap ∩  cdot ⋅  cdots ⋯  chi χ \
    circ ∘  coker coker  complement ∁  cong ≅  coprod ∐  cos cos  cot cot  csc csc  cup ∪ \
    curvearrowright ↷  dashrightarrow ⇢  dashv ⊣  delta δ  det det  dim dim  div ÷  dots … \
    downarrow ↓  ell ℓ  emptyset ∅  epsilon ε  equiv ≡  eta η  exists ∃  exp exp  flat ♭ \
    forall ∀  gamma γ  ge ≥  geq ≥  geqslant ⩾  gets ←  gg ≫  hbar ℏ  hom hom \
    hookleftarrow ↩  hookrightarrow ↪  iiint ∭  iint ∬  im im  imath ı  in ∈  inf inf \
    infty ∞  int ∫  iota ι  jmath ȷ  kappa κ  ker ker  lVert ‖  lambda λ  land ∧  langle ⟨ \
    lbrace {  le ≤  leftarrow ←  leftrightarrow ↔  leq ≤  leqslant ⩽  lim lim  ln ln \
    lnot ¬  log log  longleftarrow ⟵  longleftrightarrow ⟷  longrightarrow ⟶  lor ∨ \
    lvert |  mapsto ↦  max max  mid ∣  min min  models ⊨  mp ∓  mu μ  nabla ∇  natural ♮ \
    ne ≠  neg ¬  neq ≠  ngeqslant ⩾̸  ni ∋  nleqslant ⩽̸  notin ∉  nprec ⊀  nsubset ⊄ \
    nsupset ⊅  nsupseteq ⊉  nu ν  odot ⊙  oint ∮  omega ω  ominus ⊖  oplus ⊕  oslash ⊘ \
    otimes ⊗  parallel ∥  partial ∂  perp ⊥  phi φ  pi π  pm ±  prec ≺  preceq ≼  prime ′ \
    prod ∏  propto ∝  psi ψ  rVert ‖  rangle ⟩  rbrace }  rho ρ  rightarrow → \
    rightsquigarrow ↝  rvert |  sec sec  setminus ∖  sharp ♯  sigma σ  sim ∼  simeq ≃ \
    sin sin  sqcup ⊔  square □  star ⋆  subset ⊂  subseteq ⊆  subsetneq ⊊  succeq ≽  sum ∑ \
    sup sup  supset ⊃  supseteq ⊇  supsetneq ⊋  tan tan  tau τ  theta θ  times ×  to → \
    twoheadrightarrow ↠  uparrow ↑  updownarrow ↕  upsilon υ  varepsilon ϵ  varkappa ϰ \
    varnothing ∅  varphi ϕ  varpi ϖ  varrho ϱ  varsigma ς  vartheta ϑ  vdash ⊢  vee ∨ \
    wedge ∧  wp ℘  wr ≀  xi ξ  zeta ζ";

/// Second names for commands. The Unicode text would come back as the first name, so a translation
/// in place refuses them.
const ALIASES: [&str; 12] = [
    "dots",
    "ge",
    "gets",
    "lVert",
    "land",
    "le",
    "lnot",
    "lor",
    "ne",
    "rVert",
    "rightarrow",
    "varnothing",
];

/// Characters and their small forms.
pub type SmallForms = (&'static str, &'static str);
pub const SUPERSCRIPTS: SmallForms = (
    "0123456789+=()abcdefghnijklmoprstuvwxyzABDEGHIJKLMNOPRTUVW-",
    "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁿⁱʲᵏˡᵐᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂ⁻",
);
pub const SUBSCRIPTS: SmallForms = (
    "0123456789+-=()aehjklmnoprstuvxi",
    "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑₕⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓᵢ",
);

pub fn symbol(name: &str) -> Option<&'static str> {
    let mut words = SYMBOLS.split_ascii_whitespace();
    while let (Some(known), Some(form)) = (words.next(), words.next()) {
        if known == name {
            return Some(form);
        }
    }
    None
}

pub fn is_alias(name: &str) -> bool {
    ALIASES.contains(&name)
}

/// `text` in small characters, unless one of them has no small form.
pub fn small(text: &str, (plain, small): SmallForms) -> Option<String> {
    let find = |c| {
        plain
            .chars()
            .zip(small.chars())
            .find(|(known, _)| *known == c)
    };
    text.chars().map(|c| Some(find(c)?.1)).collect()
}
