# Object systems and dispatch

Use original and generated packages to compare construction, dispatch, inheritance
and printing. Run each fixture with the Linked package absent, installed and already
loaded. Keep blocking constructs that slinker cannot represent.

## S4 (#8)

- Represent class definitions, generics, method tables, validity and initialize methods, class
  unions, and `setOldClass` registrations, and retain them by demand.
- Give Linked classes an identity that cannot collide with the real package's when both are loaded.
  `class(x)`, `is()`, `isVirtualClass()`, and `show()` must report what the original reports.
- Decide what happens to S4 objects saved by the original package and read by the generated one, and
  the reverse.

## Closed-world declarations (#2)

[Current declarations](../docs/declarations.md) describe individual bindings.
A declaration on a generic would cover calls across the generated package.
Reject malformed declarations and any declaration that excludes a class a static
call can prove.

- Let the author list the classes a generic can receive once, at the generic.
- Let a Root author state such facts about Linked code, whose source they cannot annotate. Decide
  where these live and tie each one to the exact package version it describes.
- Extend declared classes to S4, S7, and R6 as each system gains support, one constructor per system.
- Consider an opt-in runtime check for violated declarations only if it preserves
  argument forcing order.
- A closed world covers only the calls the generated package makes. Methods another package registers
  on an External generic stay visible, and a declaration must not claim otherwise.

## R6 (#7)

- Retain generators with their methods, active bindings, private members, and inheritance across
  Linked packages. A parent class is looked up when an object is created, so that lookup must reach
  the private copy.
- Keep whole classes at first. `self$name` and `private$name` prune members only with proof that no
  computed access exists.

## S7 (#4)

- Retain classes, properties, generics, and methods, including methods S7 registers at load through
  `S7::methods_register()` on S3, S4, and External generics.
- Preserve the package-qualified class names S7 dispatches on, without colliding with the real package.

Use [voucher with fs Linked](voucher.md) to investigate S4 class metadata alongside
load hooks. Keep the class identity and serialization decisions with the author.
