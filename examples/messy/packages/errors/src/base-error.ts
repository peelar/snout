export class BaseError extends Error {
  static subclass(name: string) {
    return class extends BaseError {
      override name = name;
    };
  }
}
