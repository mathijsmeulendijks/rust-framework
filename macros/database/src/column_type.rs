//! The `#[db::column_type]` attribute, which makes a `ColumnType` bind and decode like a built-in type.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ItemImpl;
use syn::parse::Nothing;

pub(crate) fn expand(_: Nothing, item: ItemImpl) -> syn::Result<TokenStream> {
    let is_column_type = item.trait_.as_ref().is_some_and(|(negative, path, _)| {
        negative.is_none()
            && path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "ColumnType")
    });
    if !is_column_type {
        return Err(syn::Error::new_spanned(
            &item.self_ty,
            "`#[db::column_type]` goes on an implementation of `ColumnType`, such as `impl db::ColumnType for Inet`",
        ));
    }

    let name = &item.self_ty;
    let (implementation, _, constraints) = item.generics.split_for_impl();
    let mut borrowing = item.generics.clone();
    borrowing.params.insert(0, syn::parse_quote!('__laravel));
    let (borrowing, _, _) = borrowing.split_for_impl();

    Ok(quote! {
        #item

        impl #implementation ::laravel::db::Nullable for #name #constraints {
            fn null() -> ::laravel::db::Value<'static> {
                ::laravel::db::Value::Custom(::laravel::db::CustomValue::null::<Self>())
            }
        }
        impl #borrowing ::core::convert::From<#name> for ::laravel::db::Value<'__laravel> #constraints {
            fn from(__laravel_value: #name) -> Self {
                Self::Custom(::laravel::db::CustomValue::new(__laravel_value))
            }
        }
        impl #borrowing ::core::convert::From<&'__laravel #name> for ::laravel::db::Value<'__laravel> #constraints {
            fn from(__laravel_value: &'__laravel #name) -> Self {
                Self::Custom(::laravel::db::CustomValue::borrowed(__laravel_value))
            }
        }
        impl #borrowing ::core::convert::From<&&'__laravel #name> for ::laravel::db::Value<'__laravel> #constraints {
            fn from(__laravel_value: &&'__laravel #name) -> Self {
                <Self as ::core::convert::From<&'__laravel #name>>::from(*__laravel_value)
            }
        }
        impl #implementation ::laravel::db::Decode for #name #constraints {
            fn decode(__laravel_row: &::laravel::db::Row, __laravel_index: usize) -> ::laravel::Result<Self> {
                <Self as ::laravel::db::ColumnType>::decode(__laravel_row.raw(__laravel_index)?)
            }
        }
    })
}
