//! The parts of the derives that are specific to ClickHouse.

use super::attributes::{parse_child_attributes, SqlxContainerAttributes};
use super::rename_all;
use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{parse_quote, DeriveInput, Field, Generics, Type, WherePredicate};

pub fn expand_has_array_type(input: &DeriveInput) -> TokenStream {
    let ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    quote!(
        #[automatically_derived]
        impl #impl_generics ::sqlx::clickhouse::types::ClickHouseHasArrayType
            for #ident #ty_generics
        #where_clause
        {
        }
    )
}

pub fn expand_strong_enum_type(input: &DeriveInput) -> TokenStream {
    let ident = &input.ident;

    quote!(
        #[automatically_derived]
        impl ::sqlx::Type<::sqlx::ClickHouse> for #ident {
            fn type_info() -> ::sqlx::clickhouse::ClickHouseTypeInfo {
                <::std::primitive::str as ::sqlx::Type<::sqlx::ClickHouse>>::type_info()
            }

            fn compatible(
                ty: &::sqlx::clickhouse::ClickHouseTypeInfo,
            ) -> ::std::primitive::bool {
                <::std::primitive::str as ::sqlx::Type<::sqlx::ClickHouse>>::compatible(ty)
            }
        }
    )
}

pub fn expand_struct_type(
    input: &DeriveInput,
    attributes: &SqlxContainerAttributes,
    fields: &Punctuated<Field, Comma>,
) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let len = fields.len();
    let names = field_names(attributes, fields)?;
    let types = fields.iter().map(|field| &field.ty);

    let generics = with_bounds(&input.generics, fields, |ty| vec![type_bound(ty)]);
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

    Ok(quote!(
        #[automatically_derived]
        impl #impl_generics ::sqlx::Type<::sqlx::ClickHouse> for #ident #ty_generics
        #where_clause
        {
            fn type_info() -> ::sqlx::clickhouse::ClickHouseTypeInfo {
                ::sqlx::clickhouse::ClickHouseTypeInfo::__tuple(::std::vec![
                    #((#names, <#types as ::sqlx::Type<::sqlx::ClickHouse>>::type_info())),*
                ])
            }

            fn compatible(
                ty: &::sqlx::clickhouse::ClickHouseTypeInfo,
            ) -> ::std::primitive::bool {
                ty.__is_tuple(#len)
            }
        }
    ))
}

pub fn expand_struct_encode(
    input: &DeriveInput,
    attributes: &SqlxContainerAttributes,
    fields: &Punctuated<Field, Comma>,
) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let names = field_names(attributes, fields)?;
    let ids = fields.iter().map(|field| &field.ident);

    let mut generics = with_bounds(&input.generics, fields, |ty| {
        vec![parse_quote!(
            for<'encode> #ty: ::sqlx::encode::Encode<'encode, ::sqlx::ClickHouse>
        )]
    });
    let (_, ty_generics, _) = input.generics.split_for_impl();
    generics.params.push(parse_quote!('q));
    let (impl_generics, _, where_clause) = generics.split_for_impl();

    Ok(quote!(
        #[automatically_derived]
        impl #impl_generics ::sqlx::encode::Encode<'q, ::sqlx::ClickHouse> for #ident #ty_generics
        #where_clause
        {
            fn encode_by_ref(
                &self,
                buf: &mut ::sqlx::clickhouse::ClickHouseArgumentBuffer,
            ) -> ::std::result::Result<::sqlx::encode::IsNull, ::sqlx::error::BoxDynError> {
                let mut encoder =
                    ::sqlx::clickhouse::types::ClickHouseTupleEncoder::default();

                #(encoder.encode_field(#names, &self.#ids)?;)*

                encoder.finish(buf)
            }
        }
    ))
}

pub fn expand_struct_decode(
    input: &DeriveInput,
    attributes: &SqlxContainerAttributes,
    fields: &Punctuated<Field, Comma>,
) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let names = field_names(attributes, fields)?;
    let ids = fields.iter().map(|field| &field.ident);
    let types = fields.iter().map(|field| &field.ty);

    let mut generics = with_bounds(&input.generics, fields, |ty| {
        vec![
            parse_quote!(#ty: ::sqlx::decode::Decode<'r, ::sqlx::ClickHouse>),
            type_bound(ty),
        ]
    });
    let (_, ty_generics, _) = input.generics.split_for_impl();
    generics.params.push(parse_quote!('r));
    let (impl_generics, _, where_clause) = generics.split_for_impl();

    Ok(quote!(
        #[automatically_derived]
        impl #impl_generics ::sqlx::decode::Decode<'r, ::sqlx::ClickHouse> for #ident #ty_generics
        #where_clause
        {
            fn decode(
                value: ::sqlx::clickhouse::ClickHouseValueRef<'r>,
            ) -> ::std::result::Result<Self, ::sqlx::error::BoxDynError> {
                let mut decoder =
                    ::sqlx::clickhouse::types::ClickHouseTupleDecoder::new(value)?;

                ::std::result::Result::Ok(#ident {
                    #(#ids: decoder.try_decode::<#types>(#names)?),*
                })
            }
        }
    ))
}

/// Get the names of the tuple elements.
fn field_names(
    attributes: &SqlxContainerAttributes,
    fields: &Punctuated<Field, Comma>,
) -> syn::Result<Vec<String>> {
    fields
        .iter()
        .map(|field| {
            let name = field
                .ident
                .as_ref()
                .map(|ident| ident.unraw().to_string())
                .unwrap_or_default();
            let rename = parse_child_attributes(&field.attrs)?.rename;

            Ok(rename.unwrap_or_else(|| match attributes.rename_all {
                Some(pattern) => rename_all(&name, pattern),
                None => name,
            }))
        })
        .collect()
}

/// Add bounds for the types of all fields.
///
/// The bounds let a struct compile that has a field without an implementation for ClickHouse, if
/// the struct is only for a different database.
fn with_bounds(
    generics: &Generics,
    fields: &Punctuated<Field, Comma>,
    bounds: impl Fn(&Type) -> Vec<WherePredicate>,
) -> Generics {
    let mut generics = generics.clone();
    generics
        .make_where_clause()
        .predicates
        .extend(fields.iter().flat_map(|field| bounds(&field.ty)));
    generics
}

/// The compiler rejects a bound that is never true, except if it has a `for<'any>` clause.
fn type_bound(ty: &Type) -> WherePredicate {
    parse_quote!(for<'any> #ty: ::sqlx::Type<::sqlx::ClickHouse>)
}
