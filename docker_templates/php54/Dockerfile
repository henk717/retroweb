FROM php:5.4-apache

# Common extensions used by PHP-Nuke-era applications; mod_rewrite is needed
# by many .htaccess-based installations.
RUN docker-php-ext-install mysql mysqli pdo_mysql \
    && a2enmod rewrite
